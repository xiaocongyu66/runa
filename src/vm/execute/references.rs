use super::super::cleanup::{clone_value_owned, release_payload, release_value, transfer_value};
use super::super::own::OwnHeap;
use super::super::rc::{RcAllocError, RcPayload, RcSetError};
use super::super::value::{StringPool, Value, arena_err, err};
use super::super::{Instruction, OwnId, RcHeap, RcId};
use super::util::{check_value_slot, push_value};
use crate::arena::Arena;
use crate::scope::EXTERNAL_OWNER;
use crate::{Error, Position, Program};

pub(super) struct Context<'a, 's> {
    pub stack: &'a mut Vec<Value>,
    pub locals: &'a mut [Value],
    pub base: usize,
    pub arena: &'a mut Arena<Value>,
    pub rc: &'a mut RcHeap,
    pub own: &'a mut OwnHeap,
    pub strings: &'a mut StringPool<'s>,
    pub program: &'a Program,
    pub position: Position,
    pub value_slot_limit: usize,
    pub track_refs: bool,
}

fn make_tagged_object(
    type_id: usize,
    tag: i64,
    payload: Value,
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<Value, Error> {
    let mut stage = arena
        .preflight(&[2])
        .map_err(|error| arena_err(position, error))?;
    Arena::stage_object(&mut stage, vec![Value::Int(tag), payload])
        .map_err(|error| arena_err(position, error))?;
    let handle = arena
        .commit(stage)
        .map_err(|error| arena_err(position, error))?[0];
    Ok(Value::Obj {
        handle,
        type_id: crate::semantic::TypeId(type_id as u32),
    })
}

fn make_ref_error(
    result_type: usize,
    message: &str,
    strings: &mut StringPool<'_>,
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<Value, Error> {
    let index = strings.push(message.to_string(), position)?;
    make_tagged_object(result_type, 1, Value::Str(index), arena, position)
}

pub(super) fn handle(instruction: Instruction<()>, context: Context<'_, '_>) -> Result<(), Error> {
    let Context {
        stack,
        locals,
        base,
        arena,
        rc,
        own,
        strings,
        program,
        position,
        value_slot_limit,
        track_refs,
    } = context;
    match instruction {
        Instruction::ResultIsOk(_) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Result stack underflow"))?;
            let Value::Obj { handle, type_id } = value else {
                return Err(err(position, "Result test requires Result"));
            };
            if !matches!(
                program.types.get(type_id.0 as usize),
                Some(crate::semantic::TypeDesc::Result { .. })
            ) {
                return Err(err(position, "Result test type mismatch"));
            }
            let fields = arena
                .get(handle)
                .ok_or_else(|| err(position, "invalid Result object handle"))?;
            if fields.len() != 2 {
                return Err(err(position, "invalid Result object layout"));
            }
            let is_ok = match fields[0] {
                Value::Int(0) => true,
                Value::Int(1) => false,
                _ => return Err(err(position, "invalid Result object tag")),
            };
            if track_refs {
                release_value(value, arena, strings, rc, own, position)?;
            }
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::Bool(is_ok),
                position,
            )?;
        }
        Instruction::ResultPayload(type_id, is_err, _) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Result stack underflow"))?;
            let Value::Obj {
                handle,
                type_id: actual,
            } = value
            else {
                return Err(err(position, "Result payload requires Result"));
            };
            if actual.0 as usize != type_id
                || !matches!(
                    program.types.get(type_id),
                    Some(crate::semantic::TypeDesc::Result { .. })
                )
            {
                return Err(err(position, "Result payload type mismatch"));
            }
            let fields = arena
                .get(handle)
                .ok_or_else(|| err(position, "invalid Result object handle"))?;
            if fields.len() != 2 {
                return Err(err(position, "invalid Result object layout"));
            }
            let expected_tag = i64::from(is_err);
            if fields[0] != Value::Int(expected_tag) {
                return Err(err(position, "Result payload tag mismatch"));
            }
            check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
            let payload = clone_value_owned(fields[1], arena, strings, rc, position)?;
            if track_refs {
                release_value(value, arena, strings, rc, own, position)?;
            }
            push_value(stack, locals.len(), value_slot_limit, payload, position)?;
        }
        Instruction::RefNew(result_type, _) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Ref constructor stack underflow"))?;
            let inner = match program.types.get(result_type) {
                Some(crate::semantic::TypeDesc::Ref(inner)) => *inner,
                _ => return Err(err(position, "invalid Ref result type metadata")),
            };
            let payload = match value {
                Value::Own(bits) => RcPayload::Owned(
                    own.take(OwnId::from_bits(bits))
                        .map_err(|error| error.into_error(position))?,
                ),
                value => RcPayload::Arena(value),
            };
            if let RcPayload::Arena(value) = &payload {
                transfer_value(*value, EXTERNAL_OWNER, arena, strings, position)?;
            }
            let id = match rc.try_alloc_payload(payload, inner) {
                Ok(id) => id,
                Err(RcAllocError { error, payload }) => {
                    if track_refs {
                        release_payload(payload, arena, strings, rc, own, position)?;
                    }
                    return Err(error.into_error(position));
                }
            };
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::Ref(id.bits()),
                position,
            )?;
        }
        Instruction::RefGet(result_type, _) => {
            let receiver = stack
                .pop()
                .ok_or_else(|| err(position, "verified Ref get stack underflow"))?;
            let Value::Ref(bits) = receiver else {
                return Err(err(position, "Ref get requires Ref"));
            };
            let (ok, err_type) = match program.types.get(result_type) {
                Some(crate::semantic::TypeDesc::Result { ok, err }) => (*ok, *err),
                _ => return Err(err(position, "invalid Ref get result type metadata")),
            };
            if err_type.0 != 2 {
                return Err(err(position, "Ref get error type must be String"));
            }
            let id = RcId::from_bits(bits);
            if rc.pointee_type(id).map_err(|e| e.into_error(position))?.0 != ok.0 {
                return Err(err(position, "Ref get pointee type mismatch"));
            }
            let payload = match rc.try_get(id) {
                Ok(Ok(guard)) => {
                    let payload = match &*guard {
                        RcPayload::Arena(value) => RcPayload::Arena(*value),
                        RcPayload::Owned(value) => RcPayload::Owned(value.clone()),
                    };
                    drop(guard);
                    Ok(payload)
                }
                Ok(Err(message)) => Err(message),
                Err(error) => return Err(error.into_error(position)),
            };
            let payload = match payload {
                Ok(payload) => payload,
                Err(message) => {
                    let result = make_ref_error(result_type, message, strings, arena, position)?;
                    if track_refs {
                        release_value(receiver, arena, strings, rc, own, position)?;
                    }
                    push_value(stack, locals.len(), value_slot_limit, result, position)?;
                    return Ok(());
                }
            };
            let value = match payload {
                RcPayload::Arena(value) => clone_value_owned(value, arena, strings, rc, position)?,
                RcPayload::Owned(value) => value.to_value(arena, strings, rc, program, position)?,
            };
            let result = make_tagged_object(result_type, 0, value, arena, position)?;
            if track_refs {
                release_value(receiver, arena, strings, rc, own, position)?;
            }
            push_value(stack, locals.len(), value_slot_limit, result, position)?;
        }
        Instruction::RefSet(result_type, _) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Ref set stack underflow"))?;
            let receiver = stack
                .pop()
                .ok_or_else(|| err(position, "verified Ref set stack underflow"))?;
            let Value::Ref(bits) = receiver else {
                return Err(err(position, "Ref set requires Ref"));
            };
            let (ok, err_type) = match program.types.get(result_type) {
                Some(crate::semantic::TypeDesc::Result { ok, err }) => (*ok, *err),
                _ => return Err(err(position, "invalid Ref set result type metadata")),
            };
            if err_type.0 != 2 {
                return Err(err(position, "Ref set error type must be String"));
            }
            let id = RcId::from_bits(bits);
            if rc.pointee_type(id).map_err(|e| e.into_error(position))?.0 != ok.0 {
                return Err(err(position, "Ref set pointee type mismatch"));
            }
            let payload = match value {
                Value::Own(bits) => RcPayload::Owned(
                    own.take(OwnId::from_bits(bits))
                        .map_err(|error| error.into_error(position))?,
                ),
                value => RcPayload::Arena(value),
            };
            if let RcPayload::Arena(value) = &payload {
                transfer_value(*value, EXTERNAL_OWNER, arena, strings, position)?;
            }
            let returned = match &payload {
                RcPayload::Arena(value) => clone_value_owned(*value, arena, strings, rc, position),
                RcPayload::Owned(value) => value.to_value(arena, strings, rc, program, position),
            };
            let returned = match returned {
                Ok(value) => value,
                Err(error) => {
                    if track_refs {
                        release_payload(payload, arena, strings, rc, own, position)?;
                    }
                    return Err(error);
                }
            };
            let result = match rc.try_set(id, payload) {
                Ok(Ok(old)) => {
                    if track_refs {
                        release_payload(old, arena, strings, rc, own, position)?;
                    }
                    make_tagged_object(result_type, 0, returned, arena, position)?
                }
                Ok(Err(RcSetError::Borrowed { message, value })) => {
                    if track_refs {
                        release_payload(value, arena, strings, rc, own, position)?;
                        release_value(returned, arena, strings, rc, own, position)?;
                    }
                    make_ref_error(result_type, message, strings, arena, position)?
                }
                Ok(Err(RcSetError::SharedQuota(value, detail))) => {
                    if track_refs {
                        release_payload(value, arena, strings, rc, own, position)?;
                        release_value(returned, arena, strings, rc, own, position)?;
                    }
                    return Err(Error::at(
                        crate::ErrorKind::Resource,
                        position,
                        "shared memory budget exhausted",
                    )
                    .with_resource_detail(*detail));
                }
                Ok(Err(RcSetError::Quota(value))) => {
                    if track_refs {
                        release_payload(value, arena, strings, rc, own, position)?;
                        release_value(returned, arena, strings, rc, own, position)?;
                    }
                    return Err(super::super::rc::RcError::Quota.into_error(position));
                }
                Ok(Err(RcSetError::SizeOverflow(value))) => {
                    if track_refs {
                        release_payload(value, arena, strings, rc, own, position)?;
                        release_value(returned, arena, strings, rc, own, position)?;
                    }
                    return Err(super::super::rc::RcError::SizeOverflow.into_error(position));
                }
                Err(error) => return Err(error.into_error(position)),
            };
            if track_refs {
                release_value(receiver, arena, strings, rc, own, position)?;
            }
            push_value(stack, locals.len(), value_slot_limit, result, position)?;
        }
        Instruction::WeakDowngrade(result_type, _) => {
            let receiver = stack
                .pop()
                .ok_or_else(|| err(position, "verified WeakRef downgrade stack underflow"))?;
            let Value::Ref(bits) = receiver else {
                return Err(err(position, "WeakRef downgrade requires Ref"));
            };
            let inner = match program.types.get(result_type) {
                Some(crate::semantic::TypeDesc::WeakRef(inner)) => *inner,
                _ => return Err(err(position, "invalid WeakRef result type metadata")),
            };
            let id = RcId::from_bits(bits);
            if rc.pointee_type(id).map_err(|e| e.into_error(position))?.0 != inner.0 {
                return Err(err(position, "WeakRef downgrade pointee type mismatch"));
            }
            let (id, contained) = rc
                .downgrade(id)
                .map_err(|error| error.into_error(position))?;
            if let Some(value) = contained {
                release_payload(value, arena, strings, rc, own, position)?;
            }
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::WeakRef(id.bits()),
                position,
            )?;
        }
        Instruction::WeakUpgrade(result_type, _) => {
            let receiver = stack
                .pop()
                .ok_or_else(|| err(position, "verified WeakRef upgrade stack underflow"))?;
            let Value::WeakRef(bits) = receiver else {
                return Err(err(position, "WeakRef upgrade requires WeakRef"));
            };
            let ref_type = match program.types.get(result_type) {
                Some(crate::semantic::TypeDesc::Option(ref_type)) => *ref_type,
                _ => {
                    return Err(err(
                        position,
                        "invalid WeakRef upgrade result type metadata",
                    ));
                }
            };
            let inner = match program.types.get(ref_type.0 as usize) {
                Some(crate::semantic::TypeDesc::Ref(inner)) => *inner,
                _ => return Err(err(position, "WeakRef upgrade Option payload must be Ref")),
            };
            let id = RcId::from_bits(bits);
            if rc.pointee_type(id).map_err(|e| e.into_error(position))?.0 != inner.0 {
                return Err(err(position, "WeakRef upgrade pointee type mismatch"));
            }
            let upgraded = rc.upgrade(id).map_err(|error| error.into_error(position))?;
            let result = if let Some(id) = upgraded {
                make_tagged_object(result_type, 1, Value::Ref(id.bits()), arena, position)?
            } else {
                make_tagged_object(result_type, 0, Value::Int(0), arena, position)?
            };
            push_value(stack, locals.len(), value_slot_limit, result, position)?;
        }
        Instruction::OptionIsSome(_) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Option test stack underflow"))?;
            let Value::Obj { handle, type_id } = value else {
                return Err(err(position, "Option test requires Option"));
            };
            if !matches!(
                program.types.get(type_id.0 as usize),
                Some(crate::semantic::TypeDesc::Option(_))
            ) {
                return Err(err(position, "Option test type mismatch"));
            }
            let fields = arena
                .get(handle)
                .ok_or_else(|| err(position, "invalid Option object handle"))?;
            if fields.len() != 2 {
                return Err(err(position, "invalid Option object layout"));
            }
            let is_some = match fields[0] {
                Value::Int(0) => false,
                Value::Int(1) => true,
                _ => return Err(err(position, "invalid Option object tag")),
            };
            if track_refs {
                release_value(value, arena, strings, rc, own, position)?;
            }
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::Bool(is_some),
                position,
            )?;
        }
        Instruction::OptionPayload(option_type, _) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Option payload stack underflow"))?;
            let Value::Obj {
                handle,
                type_id: actual,
            } = value
            else {
                return Err(err(position, "Option payload requires Option"));
            };
            if actual.0 as usize != option_type
                || !matches!(
                    program.types.get(option_type),
                    Some(crate::semantic::TypeDesc::Option(_))
                )
            {
                return Err(err(position, "Option payload type mismatch"));
            }
            let fields = arena
                .get(handle)
                .ok_or_else(|| err(position, "invalid Option object handle"))?;
            if fields.len() != 2 || fields[0] != Value::Int(1) {
                return Err(err(position, "Option payload requires Some"));
            }
            check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
            let payload = clone_value_owned(fields[1], arena, strings, rc, position)?;
            if track_refs {
                release_value(value, arena, strings, rc, own, position)?;
            }
            push_value(stack, locals.len(), value_slot_limit, payload, position)?;
        }
        Instruction::Pop(_) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified Pop stack underflow"))?;
            if track_refs {
                release_value(value, arena, strings, rc, own, position)?;
            }
        }
        Instruction::DropSlot(slot, _) => {
            let index = base
                .checked_add(slot)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            let value = *locals
                .get(index)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            if track_refs {
                release_value(value, arena, strings, rc, own, position)?;
            }
            locals[index] = Value::Int(0);
        }
        _ => unreachable!("non-reference instruction dispatched to reference handler"),
    }
    Ok(())
}

#[cfg(test)]
mod adversarial_tests {
    use super::*;
    use crate::vm::own::{OwnHeap, OwnValue};

    fn ref_program() -> Program {
        Program {
            features: crate::bytecode::features::SUPPORTED,
            code: Vec::new(),
            positions: Vec::new(),
            constants: Vec::new(),
            locals: 0,
            functions: Vec::new(),
            types: vec![
                crate::semantic::TypeDesc::Int,
                crate::semantic::TypeDesc::Bool,
                crate::semantic::TypeDesc::String,
                crate::semantic::TypeDesc::Ref(crate::semantic::TypeId(0)),
                crate::semantic::TypeDesc::Ref(crate::semantic::TypeId(3)),
            ],
            records: Vec::new(),
            function_types: Vec::new(),
            local_types: Vec::new(),
            local_owns: Vec::new(),
            entry_function: None,
            mutation_paths: Vec::new(),
            region_budgets: Vec::new(),
        }
    }

    #[test]
    fn ref_new_rc_quota_failure_releases_owned_ref_leaf() {
        let position = Position { line: 1, column: 1 };
        let mut rc = RcHeap::new(80);
        let leaf = rc.alloc(Value::Int(1), crate::semantic::TypeId(0)).unwrap();
        let mut own = OwnHeap::new(80);
        let owned = own
            .alloc(OwnValue::Ref(leaf.bits()), crate::semantic::TypeId(3))
            .unwrap();
        let program = ref_program();
        let mut stack = vec![Value::Own(owned.bits())];
        let mut locals = [];
        let mut arena = Arena::new(1024);
        let mut strings = StringPool::new(&[], 1024);
        let error = handle(
            Instruction::RefNew(4, ()),
            Context {
                stack: &mut stack,
                locals: &mut locals,
                base: 0,
                arena: &mut arena,
                rc: &mut rc,
                own: &mut own,
                strings: &mut strings,
                program: &program,
                position,
                value_slot_limit: 100,
                track_refs: true,
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Resource);
        assert!(!rc.is_live(leaf));
        assert_eq!(rc.used_bytes(), 0);
    }

    #[test]
    fn ref_new_rc_quota_failure_releases_arena_ref_leaf() {
        let position = Position { line: 1, column: 1 };
        let mut rc = RcHeap::new(80);
        let leaf = rc.alloc(Value::Int(1), crate::semantic::TypeId(0)).unwrap();
        let program = ref_program();
        let mut stack = vec![Value::Ref(leaf.bits())];
        let mut locals = [];
        let mut arena = Arena::new(1024);
        let mut strings = StringPool::new(&[], 1024);
        let mut own = OwnHeap::new(1024);
        let error = handle(
            Instruction::RefNew(4, ()),
            Context {
                stack: &mut stack,
                locals: &mut locals,
                base: 0,
                arena: &mut arena,
                rc: &mut rc,
                own: &mut own,
                strings: &mut strings,
                program: &program,
                position,
                value_slot_limit: 100,
                track_refs: true,
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Resource);
        assert!(!rc.is_live(leaf));
        assert_eq!(rc.used_bytes(), 0);
    }
}
