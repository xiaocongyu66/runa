use super::super::cleanup::{release_owned, release_value};
use super::super::rc::{RcHeap, RcId};
use super::super::value::{StringPool, Value, arena_err, err, resource_err};
use super::{OWN_VALUE_HEADER_BYTES, OwnError, OwnHeap};
use crate::arena::Arena;
use crate::semantic::{TypeDesc, TypeId};
use crate::{Error, Position, Program};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OwnValue {
    Int(i64),
    Bool(bool),
    Str(String),
    Array {
        type_id: TypeId,
        items: Vec<OwnValue>,
    },
    Record {
        type_id: TypeId,
        fields: Vec<OwnValue>,
    },
    Result {
        type_id: TypeId,
        is_err: bool,
        payload: Box<OwnValue>,
    },
    Option {
        type_id: TypeId,
        is_some: bool,
        payload: Box<OwnValue>,
    },
    Ref(u64),
    WeakRef(u64),
    ClosureEnv {
        template: usize,
        captures: Vec<OwnValue>,
    },
}

impl OwnValue {
    pub(in crate::vm) fn from_value(
        value: Value,
        arena: &Arena<Value>,
        strings: &StringPool<'_>,
        program: &Program,
        position: Position,
    ) -> Result<Self, Error> {
        match value {
            Value::Int(value) => Ok(Self::Int(value)),
            Value::Bool(value) => Ok(Self::Bool(value)),
            Value::Str(index) => strings
                .get_cow(index)
                .map(|value| Self::Str(value.into_owned()))
                .ok_or_else(|| err(position, "string index out of bounds")),
            Value::Ref(bits) => Ok(Self::Ref(bits)),
            Value::WeakRef(bits) => Ok(Self::WeakRef(bits)),
            Value::Func(template) => {
                let template = usize::try_from(template)
                    .map_err(|_| err(position, "function template index out of bounds"))?;
                program
                    .function_types
                    .get(template)
                    .ok_or_else(|| err(position, "function template index out of bounds"))?;
                Ok(Self::ClosureEnv {
                    template,
                    captures: Vec::new(),
                })
            }
            Value::Own(_) => Err(err(position, "own values cannot be nested or copied")),
            Value::Obj { handle, type_id } => {
                let fields = arena
                    .get(handle)
                    .ok_or_else(|| err(position, "invalid object handle"))?;
                match program.types.get(type_id.0 as usize) {
                    Some(TypeDesc::Fn { .. }) => {
                        if fields.len() < 2 {
                            return Err(err(position, "invalid closure object layout"));
                        }
                        let Value::Int(template) = fields[0] else {
                            return Err(err(position, "invalid closure template tag"));
                        };
                        let template = usize::try_from(template)
                            .map_err(|_| err(position, "function template index out of bounds"))?;
                        let signature = program.function_types.get(template).ok_or_else(|| {
                            err(position, "function template index out of bounds")
                        })?;
                        if !signature.is_closure
                            || signature.value_type != type_id
                            || fields.len() != signature.captures.len() + 1
                        {
                            return Err(err(position, "closure object metadata mismatch"));
                        }
                        let mut captures = Vec::new();
                        captures
                            .try_reserve(signature.captures.len())
                            .map_err(|error| resource_err(position, &format!("{error}")))?;
                        for field in &fields[1..] {
                            captures
                                .push(Self::from_value(*field, arena, strings, program, position)?);
                        }
                        Ok(Self::ClosureEnv { template, captures })
                    }
                    Some(TypeDesc::Array(_)) => {
                        let mut items = Vec::new();
                        items
                            .try_reserve(fields.len())
                            .map_err(|error| resource_err(position, &format!("{error}")))?;
                        for field in fields {
                            items
                                .push(Self::from_value(*field, arena, strings, program, position)?);
                        }
                        Ok(Self::Array { type_id, items })
                    }
                    Some(TypeDesc::Record(_)) => {
                        let mut owned = Vec::new();
                        owned
                            .try_reserve(fields.len())
                            .map_err(|error| resource_err(position, &format!("{error}")))?;
                        for field in fields {
                            owned
                                .push(Self::from_value(*field, arena, strings, program, position)?);
                        }
                        Ok(Self::Record {
                            type_id,
                            fields: owned,
                        })
                    }
                    Some(TypeDesc::Result { .. }) => {
                        if fields.len() != 2 {
                            return Err(err(position, "invalid Result object layout"));
                        }
                        let is_err = match fields[0] {
                            Value::Int(0) => false,
                            Value::Int(1) => true,
                            _ => return Err(err(position, "invalid Result object tag")),
                        };
                        Ok(Self::Result {
                            type_id,
                            is_err,
                            payload: Box::new(Self::from_value(
                                fields[1], arena, strings, program, position,
                            )?),
                        })
                    }
                    Some(TypeDesc::Option(_)) => {
                        if fields.len() != 2 {
                            return Err(err(position, "invalid Option object layout"));
                        }
                        let is_some = match fields[0] {
                            Value::Int(0) => false,
                            Value::Int(1) => true,
                            _ => return Err(err(position, "invalid Option object tag")),
                        };
                        Ok(Self::Option {
                            type_id,
                            is_some,
                            payload: Box::new(Self::from_value(
                                fields[1], arena, strings, program, position,
                            )?),
                        })
                    }
                    _ => Err(err(position, "own value has non-aggregate type")),
                }
            }
        }
    }

    pub(in crate::vm) fn to_value(
        &self,
        arena: &mut Arena<Value>,
        strings: &mut StringPool<'_>,
        rc: &mut RcHeap,
        program: &Program,
        position: Position,
    ) -> Result<Value, Error> {
        match self {
            Self::Int(value) => Ok(Value::Int(*value)),
            Self::Bool(value) => Ok(Value::Bool(*value)),
            Self::Str(value) => {
                let index = strings.push(value.clone(), position)?;
                Ok(Value::Str(index))
            }
            Self::Array { type_id, items } => {
                let values =
                    self.children_to_values(items, arena, strings, rc, program, position)?;
                commit_object(*type_id, values, arena, position)
            }
            Self::Record { type_id, fields } => {
                let values =
                    self.children_to_values(fields, arena, strings, rc, program, position)?;
                commit_object(*type_id, values, arena, position)
            }
            Self::Result {
                type_id,
                is_err,
                payload,
            } => {
                let value = payload.to_value(arena, strings, rc, program, position)?;
                commit_tagged(*type_id, i64::from(*is_err), value, arena, position)
            }
            Self::Option {
                type_id,
                is_some,
                payload,
            } => {
                let value = payload.to_value(arena, strings, rc, program, position)?;
                commit_tagged(*type_id, i64::from(*is_some), value, arena, position)
            }
            Self::ClosureEnv { template, captures } => {
                let signature = program
                    .function_types
                    .get(*template)
                    .ok_or_else(|| err(position, "function template index out of bounds"))?;
                if signature.captures.len() != captures.len()
                    || (!signature.is_closure && !captures.is_empty())
                {
                    return Err(err(position, "closure environment metadata mismatch"));
                }
                if captures.is_empty() {
                    return Ok(Value::Func(*template as u64));
                }
                let values =
                    self.children_to_values(captures, arena, strings, rc, program, position)?;
                let mut fields = Vec::new();
                fields
                    .try_reserve(values.len() + 1)
                    .map_err(|error| resource_err(position, &format!("{error}")))?;
                fields.push(Value::Int(*template as i64));
                fields.extend(values);
                commit_object(signature.value_type, fields, arena, position)
            }
            Self::Ref(bits) => {
                rc.clone_ref(RcId::from_bits(*bits))
                    .map_err(|error| error.into_error(position))?;
                Ok(Value::Ref(*bits))
            }
            Self::WeakRef(bits) => {
                rc.clone_weak(RcId::from_bits(*bits))
                    .map_err(|error| error.into_error(position))?;
                Ok(Value::WeakRef(*bits))
            }
        }
    }

    pub(in crate::vm) fn into_value(
        self,
        arena: &mut Arena<Value>,
        strings: &mut StringPool<'_>,
        rc: &mut RcHeap,
        own: &mut OwnHeap,
        program: &Program,
        position: Position,
    ) -> Result<Value, Error> {
        match self {
            Self::Int(value) => Ok(Value::Int(value)),
            Self::Bool(value) => Ok(Value::Bool(value)),
            Self::Str(value) => Ok(Value::Str(strings.push(value, position)?)),
            Self::Ref(bits) => Ok(Value::Ref(bits)),
            Self::WeakRef(bits) => Ok(Value::WeakRef(bits)),
            Self::Array { type_id, items } => {
                let values = into_owned_values(items, arena, strings, rc, own, program, position)?;
                match commit_object_copy(type_id, &values, arena, position) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        release_partial_values(values, arena, strings, rc, own, position)?;
                        Err(error)
                    }
                }
            }
            Self::Record { type_id, fields } => {
                let values = into_owned_values(fields, arena, strings, rc, own, program, position)?;
                match commit_object_copy(type_id, &values, arena, position) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        release_partial_values(values, arena, strings, rc, own, position)?;
                        Err(error)
                    }
                }
            }
            Self::Result {
                type_id,
                is_err,
                payload,
            } => {
                let value = (*payload).into_value(arena, strings, rc, own, program, position)?;
                match commit_tagged(type_id, i64::from(is_err), value, arena, position) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        release_value(value, arena, strings, rc, own, position)?;
                        Err(error)
                    }
                }
            }
            Self::Option {
                type_id,
                is_some,
                payload,
            } => {
                let value = (*payload).into_value(arena, strings, rc, own, program, position)?;
                match commit_tagged(type_id, i64::from(is_some), value, arena, position) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        release_value(value, arena, strings, rc, own, position)?;
                        Err(error)
                    }
                }
            }
            Self::ClosureEnv { template, captures } => {
                let Some(signature) = program.function_types.get(template) else {
                    release_owned_partial(captures, arena, strings, rc, own, position)?;
                    return Err(err(position, "function template index out of bounds"));
                };
                if signature.captures.len() != captures.len()
                    || (!signature.is_closure && !captures.is_empty())
                {
                    release_owned_partial(captures, arena, strings, rc, own, position)?;
                    return Err(err(position, "closure environment metadata mismatch"));
                }
                if captures.is_empty() {
                    return Ok(Value::Func(template as u64));
                }
                let values =
                    into_owned_values(captures, arena, strings, rc, own, program, position)?;
                let mut fields = Vec::new();
                if let Err(error) = fields
                    .try_reserve(values.len() + 1)
                    .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
                {
                    release_partial_values(values, arena, strings, rc, own, position)?;
                    return Err(error);
                }
                fields.push(Value::Int(template as i64));
                fields.extend(values);
                match commit_object_copy(signature.value_type, &fields, arena, position) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        release_partial_values(fields, arena, strings, rc, own, position)?;
                        Err(error)
                    }
                }
            }
        }
    }

    fn children_to_values(
        &self,
        children: &[OwnValue],
        arena: &mut Arena<Value>,
        strings: &mut StringPool<'_>,
        rc: &mut RcHeap,
        program: &Program,
        position: Position,
    ) -> Result<Vec<Value>, Error> {
        let mut values = Vec::new();
        values
            .try_reserve(children.len())
            .map_err(|error| resource_err(position, &format!("{error}")))?;
        for child in children {
            values.push(child.to_value(arena, strings, rc, program, position)?);
        }
        Ok(values)
    }

    pub(in crate::vm) fn retain_refs(
        &self,
        rc: &mut RcHeap,
        position: Position,
    ) -> Result<(), Error> {
        enum Leaf {
            Ref(u64),
            Weak(u64),
        }

        let mut leaves = Vec::new();
        let mut pending = Vec::new();
        pending.try_reserve(1).map_err(|error| {
            resource_err(position, &format!("own retain allocation failed: {error}"))
        })?;
        pending.push(self);
        while let Some(value) = pending.pop() {
            match value {
                Self::Int(_) | Self::Bool(_) | Self::Str(_) => {}
                Self::Ref(bits) => {
                    rc.check_clone_ref(RcId::from_bits(*bits))
                        .map_err(|error| error.into_error(position))?;
                    leaves.try_reserve(1).map_err(|error| {
                        resource_err(position, &format!("own retain allocation failed: {error}"))
                    })?;
                    leaves.push(Leaf::Ref(*bits));
                }
                Self::WeakRef(bits) => {
                    rc.check_clone_weak(RcId::from_bits(*bits))
                        .map_err(|error| error.into_error(position))?;
                    leaves.try_reserve(1).map_err(|error| {
                        resource_err(position, &format!("own retain allocation failed: {error}"))
                    })?;
                    leaves.push(Leaf::Weak(*bits));
                }
                Self::Array { items, .. } => {
                    pending.try_reserve(items.len()).map_err(|error| {
                        resource_err(position, &format!("own retain allocation failed: {error}"))
                    })?;
                    pending.extend(items.iter());
                }
                Self::Record { fields, .. } => {
                    pending.try_reserve(fields.len()).map_err(|error| {
                        resource_err(position, &format!("own retain allocation failed: {error}"))
                    })?;
                    pending.extend(fields.iter());
                }
                Self::Result { payload, .. } | Self::Option { payload, .. } => {
                    pending.try_reserve(1).map_err(|error| {
                        resource_err(position, &format!("own retain allocation failed: {error}"))
                    })?;
                    pending.push(payload);
                }
                Self::ClosureEnv { captures, .. } => {
                    pending.try_reserve(captures.len()).map_err(|error| {
                        resource_err(position, &format!("own retain allocation failed: {error}"))
                    })?;
                    pending.extend(captures.iter());
                }
            }
        }
        for leaf in leaves {
            match leaf {
                Leaf::Ref(bits) => rc
                    .clone_ref(RcId::from_bits(bits))
                    .map_err(|error| error.into_error(position))?,
                Leaf::Weak(bits) => rc
                    .clone_weak(RcId::from_bits(bits))
                    .map_err(|error| error.into_error(position))?,
            }
        }
        Ok(())
    }

    pub(in crate::vm) fn logical_size(&self) -> Result<u64, OwnError> {
        let children = match self {
            Self::Int(_) | Self::Bool(_) | Self::Ref(_) | Self::WeakRef(_) => return Ok(8),
            Self::Str(value) => {
                let bytes = u64::try_from(value.len()).map_err(|_| OwnError::SizeOverflow)?;
                return bytes
                    .checked_add(OWN_VALUE_HEADER_BYTES)
                    .ok_or(OwnError::SizeOverflow);
            }
            Self::Array { items, .. } => items,
            Self::Record { fields, .. } => fields,
            Self::ClosureEnv { captures, .. } => {
                let mut total = OWN_VALUE_HEADER_BYTES
                    .checked_add(8)
                    .ok_or(OwnError::SizeOverflow)?;
                for capture in captures {
                    total = total
                        .checked_add(capture.logical_size()?)
                        .ok_or(OwnError::SizeOverflow)?;
                }
                return Ok(total);
            }
            Self::Result { payload, .. } | Self::Option { payload, .. } => {
                return payload
                    .logical_size()?
                    .checked_add(OWN_VALUE_HEADER_BYTES)
                    .ok_or(OwnError::SizeOverflow);
            }
        };
        let mut total = OWN_VALUE_HEADER_BYTES;
        for child in children {
            total = total
                .checked_add(child.logical_size()?)
                .ok_or(OwnError::SizeOverflow)?;
        }
        Ok(total)
    }
}

fn release_owned_partial(
    values: impl IntoIterator<Item = OwnValue>,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    for value in values {
        release_owned(value, arena, strings, rc, own, position)?;
    }
    Ok(())
}

fn into_owned_values(
    values: Vec<OwnValue>,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    program: &Program,
    position: Position,
) -> Result<Vec<Value>, Error> {
    let mut converted = Vec::new();
    if let Err(error) = converted
        .try_reserve(values.len())
        .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
    {
        release_owned_partial(values, arena, strings, rc, own, position)?;
        return Err(error);
    }
    let mut remaining = values.into_iter();
    while let Some(value) = remaining.next() {
        match value.into_value(arena, strings, rc, own, program, position) {
            Ok(value) => converted.push(value),
            Err(error) => {
                release_owned_partial(remaining, arena, strings, rc, own, position)?;
                release_partial_values(converted, arena, strings, rc, own, position)?;
                return Err(error);
            }
        }
    }
    Ok(converted)
}

fn release_partial_values(
    values: Vec<Value>,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    for value in values {
        release_value(value, arena, strings, rc, own, position)?;
    }
    Ok(())
}

fn commit_object_copy(
    type_id: TypeId,
    values: &[Value],
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<Value, Error> {
    let mut copy = Vec::new();
    copy.try_reserve(values.len())
        .map_err(|error| resource_err(position, &format!("{error}")))?;
    copy.extend_from_slice(values);
    commit_object(type_id, copy, arena, position)
}

fn commit_object(
    type_id: TypeId,
    values: Vec<Value>,
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<Value, Error> {
    let mut stage = arena
        .preflight(&[values.len()])
        .map_err(|error| arena_err(position, error))?;
    Arena::stage_object(&mut stage, values).map_err(|error| arena_err(position, error))?;
    let handle = arena
        .commit(stage)
        .map_err(|error| arena_err(position, error))?[0];
    Ok(Value::Obj { handle, type_id })
}

fn commit_tagged(
    type_id: TypeId,
    tag: i64,
    payload: Value,
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<Value, Error> {
    commit_object(type_id, vec![Value::Int(tag), payload], arena, position)
}
