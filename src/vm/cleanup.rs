use crate::arena::Arena;
use crate::{Error, Position};

use super::aggregate::clone_value;
use super::own::{OwnHeap, OwnId, OwnValue};
use super::rc::{RcError, RcHeap, RcId, RcPayload};
use super::value::{StringPool, Value, arena_err, err, resource_err};

pub(super) fn clone_value_owned(
    value: Value,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    position: Position,
) -> Result<Value, Error> {
    let cloned = clone_value(value, arena, strings, position)?;
    retain_value(cloned, arena, rc, position)?;
    Ok(cloned)
}

pub(super) fn retain_value(
    value: Value,
    arena: &Arena<Value>,
    rc: &mut RcHeap,
    position: Position,
) -> Result<(), Error> {
    let mut pending = Vec::new();
    pending.try_reserve(1).map_err(|error| {
        resource_err(
            position,
            &format!("reference retain allocation failed: {error}"),
        )
    })?;
    pending.push(value);
    while let Some(value) = pending.pop() {
        match value {
            Value::Ref(bits) => rc
                .clone_ref(RcId::from_bits(bits))
                .map_err(|error| error.into_error(position))?,
            Value::WeakRef(bits) => rc
                .clone_weak(RcId::from_bits(bits))
                .map_err(|error| error.into_error(position))?,
            Value::Obj { handle, .. } => {
                let fields = arena
                    .get(handle)
                    .ok_or_else(|| resource_err(position, "invalid aggregate handle"))?;
                pending.try_reserve(fields.len()).map_err(|error| {
                    resource_err(
                        position,
                        &format!("reference retain allocation failed: {error}"),
                    )
                })?;
                pending.extend_from_slice(fields);
            }
            Value::Own(_) => return Err(err(position, "own values cannot be copied")),
            Value::Int(_) | Value::Bool(_) | Value::Str(_) | Value::Func(_) => {}
        }
    }
    Ok(())
}

pub(super) fn transfer_value(
    value: Value,
    target: u64,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<(), Error> {
    let mut pending = Vec::new();
    pending
        .try_reserve(1)
        .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))?;
    pending.push(value);
    while let Some(value) = pending.pop() {
        match value {
            Value::Obj { handle, .. } => {
                let fields = arena
                    .get(handle)
                    .ok_or_else(|| resource_err(position, "invalid aggregate handle"))?;
                pending.try_reserve(fields.len()).map_err(|error| {
                    resource_err(position, &format!("allocation failed: {error}"))
                })?;
                pending.extend_from_slice(fields);
                arena
                    .transfer_object(handle, target)
                    .map_err(|error| arena_err(position, error))?;
            }
            Value::Str(index) => strings.transfer_string(index, target, position)?,
            Value::Int(_)
            | Value::Bool(_)
            | Value::Ref(_)
            | Value::WeakRef(_)
            | Value::Own(_)
            | Value::Func(_) => {}
        }
    }
    Ok(())
}

enum ReleaseItem {
    Value(Value),
    External(Value),
    Payload(RcPayload),
    Own(OwnValue),
}

pub(super) fn release_payload(
    payload: RcPayload,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    let mut pending = Vec::new();
    pending.try_reserve(1).map_err(|error| {
        resource_err(
            position,
            &format!("reference release allocation failed: {error}"),
        )
    })?;
    pending.push(ReleaseItem::Payload(payload));
    release_items(pending, arena, strings, rc, own, position)
}

pub(super) fn release_owned(
    value: OwnValue,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    let mut pending = Vec::new();
    pending.try_reserve(1).map_err(|error| {
        resource_err(
            position,
            &format!("reference release allocation failed: {error}"),
        )
    })?;
    pending.push(ReleaseItem::Own(value));
    release_items(pending, arena, strings, rc, own, position)
}

pub(super) fn release_value(
    value: Value,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    let mut pending = Vec::new();
    pending.try_reserve(1).map_err(|error| {
        resource_err(
            position,
            &format!("reference release allocation failed: {error}"),
        )
    })?;
    pending.push(ReleaseItem::Value(value));
    release_items(pending, arena, strings, rc, own, position)
}

fn release_items(
    mut pending: Vec<ReleaseItem>,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    while let Some(item) = pending.pop() {
        let (value, external) = match item {
            ReleaseItem::Value(value) => (value, false),
            ReleaseItem::External(value) => (value, true),
            ReleaseItem::Payload(RcPayload::Arena(value)) => {
                if arena.is_scoped() {
                    pending.push(ReleaseItem::External(value));
                } else {
                    pending.push(ReleaseItem::Value(value));
                }
                continue;
            }
            ReleaseItem::Payload(RcPayload::Owned(value)) | ReleaseItem::Own(value) => {
                match value {
                    OwnValue::Int(_) | OwnValue::Bool(_) | OwnValue::Str(_) => continue,
                    OwnValue::Ref(bits) => (Value::Ref(bits), false),
                    OwnValue::WeakRef(bits) => (Value::WeakRef(bits), false),
                    OwnValue::Array { items, .. } => {
                        pending.try_reserve(items.len()).map_err(|error| {
                            resource_err(
                                position,
                                &format!("reference release allocation failed: {error}"),
                            )
                        })?;
                        pending.extend(items.into_iter().map(ReleaseItem::Own));
                        continue;
                    }
                    OwnValue::Record { fields, .. } => {
                        pending.try_reserve(fields.len()).map_err(|error| {
                            resource_err(
                                position,
                                &format!("reference release allocation failed: {error}"),
                            )
                        })?;
                        pending.extend(fields.into_iter().map(ReleaseItem::Own));
                        continue;
                    }
                    OwnValue::Result { payload, .. } | OwnValue::Option { payload, .. } => {
                        pending.try_reserve(1).map_err(|error| {
                            resource_err(
                                position,
                                &format!("reference release allocation failed: {error}"),
                            )
                        })?;
                        pending.push(ReleaseItem::Own(*payload));
                        continue;
                    }
                    OwnValue::ClosureEnv { captures, .. } => {
                        pending.try_reserve(captures.len()).map_err(|error| {
                            resource_err(
                                position,
                                &format!("reference release allocation failed: {error}"),
                            )
                        })?;
                        pending.extend(captures.into_iter().map(ReleaseItem::Own));
                        continue;
                    }
                }
            }
        };
        match value {
            Value::Ref(bits) => {
                if let Some(contained) = rc
                    .release_ref(RcId::from_bits(bits))
                    .map_err(|error: RcError| error.into_error(position))?
                {
                    pending.try_reserve(1).map_err(|error| {
                        resource_err(
                            position,
                            &format!("reference release allocation failed: {error}"),
                        )
                    })?;
                    pending.push(ReleaseItem::Payload(contained));
                }
            }
            Value::WeakRef(bits) => rc
                .release_weak(RcId::from_bits(bits))
                .map_err(|error| error.into_error(position))?,
            Value::Obj { handle, .. } => {
                let fields = arena
                    .get(handle)
                    .ok_or_else(|| resource_err(position, "invalid aggregate handle"))?;
                pending.try_reserve(fields.len()).map_err(|error| {
                    resource_err(
                        position,
                        &format!("reference release allocation failed: {error}"),
                    )
                })?;
                if external {
                    pending.extend(fields.iter().copied().map(ReleaseItem::External));
                    arena
                        .take_external_object(handle)
                        .map_err(|error| arena_err(position, error))?;
                } else {
                    pending.extend(fields.iter().copied().map(ReleaseItem::Value));
                }
            }
            Value::Str(index) if external => {
                strings.take_external_string(index, position)?;
            }
            Value::Own(bits) => {
                let value = own
                    .take(OwnId::from_bits(bits))
                    .map_err(|error| error.into_error(position))?;
                pending.try_reserve(1).map_err(|error| {
                    resource_err(
                        position,
                        &format!("reference release allocation failed: {error}"),
                    )
                })?;
                pending.push(ReleaseItem::Own(value));
            }
            Value::Int(_) | Value::Bool(_) | Value::Str(_) | Value::Func(_) => {}
        }
    }
    Ok(())
}

pub(super) fn release_locals(
    locals: &mut [Value],
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<(), Error> {
    for value in locals.iter_mut() {
        release_value(*value, arena, strings, rc, own, position)?;
        *value = Value::Int(0);
    }
    Ok(())
}
