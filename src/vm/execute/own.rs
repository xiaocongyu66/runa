use super::super::cleanup::{release_owned, release_value};
use super::super::own::{OwnHeap, OwnId, OwnValue, ProjectionContext};
use super::super::value::{StringPool, Value, err};
use super::super::{Instruction, RcHeap};
use super::util::{pop_int, push_value};
use crate::arena::Arena;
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
        Instruction::OwnNew(type_id, _) => {
            let value = stack
                .pop()
                .ok_or_else(|| err(position, "verified own constructor stack underflow"))?;
            if matches!(value, Value::Own(_)) {
                return Err(err(position, "own values cannot be nested"));
            }
            let owned_value = match OwnValue::from_value(value, arena, strings, program, position) {
                Ok(value) => value,
                Err(error) => {
                    if track_refs {
                        release_value(value, arena, strings, rc, own, position)?;
                    }
                    return Err(error);
                }
            };
            let id = match own.alloc(owned_value, crate::semantic::TypeId(type_id as u32)) {
                Ok(id) => id,
                Err(error) => {
                    if track_refs {
                        release_value(value, arena, strings, rc, own, position)?;
                    }
                    return Err(error.into_error(position));
                }
            };
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::Own(id.bits()),
                position,
            )?;
        }
        Instruction::OwnMove(slot, _) => {
            let index = base
                .checked_add(slot)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            let value = *locals
                .get(index)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            if !matches!(value, Value::Own(_)) {
                return Err(err(position, "own move requires an own local"));
            }
            locals[index] = Value::Int(0);
            push_value(stack, locals.len(), value_slot_limit, value, position)?;
        }
        Instruction::OwnClone(slot, _) => {
            let index = base
                .checked_add(slot)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            let Value::Own(bits) = *locals
                .get(index)
                .ok_or_else(|| err(position, "local index out of bounds"))?
            else {
                return Err(err(position, "own clone requires an own local"));
            };
            let source = OwnId::from_bits(bits);
            let type_id = own
                .type_id(source)
                .map_err(|error| error.into_error(position))?;
            let cloned = own
                .clone_owned_value(source)
                .map_err(|error| error.into_error(position))?;
            let id = match own.alloc(cloned, type_id) {
                Ok(id) => id,
                Err(error) => return Err(error.into_error(position)),
            };
            if let Err(error) = own.retain_refs(id, rc, position) {
                let value = own
                    .take(id)
                    .map_err(|take_error| take_error.into_error(position))?;
                release_owned(value, arena, strings, rc, own, position)?;
                return Err(error);
            }
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::Own(id.bits()),
                position,
            )?;
        }
        Instruction::OwnIndex(slot, _) => {
            let index = pop_int(stack, position)?;
            let index =
                usize::try_from(index).map_err(|_| err(position, "array index out of bounds"))?;
            let local = base
                .checked_add(slot)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            let Value::Own(bits) = *locals
                .get(local)
                .ok_or_else(|| err(position, "local index out of bounds"))?
            else {
                return Err(err(position, "own index requires an own local"));
            };
            let value = own.project_index(
                OwnId::from_bits(bits),
                index,
                &mut ProjectionContext {
                    arena,
                    strings,
                    rc,
                    program,
                },
                position,
            )?;
            push_value(stack, locals.len(), value_slot_limit, value, position)?;
        }
        Instruction::OwnField(slot, field, _) => {
            let local = base
                .checked_add(slot)
                .ok_or_else(|| err(position, "local index out of bounds"))?;
            let Value::Own(bits) = *locals
                .get(local)
                .ok_or_else(|| err(position, "local index out of bounds"))?
            else {
                return Err(err(position, "own field requires an own local"));
            };
            let value = own.project_field(
                OwnId::from_bits(bits),
                field,
                &mut ProjectionContext {
                    arena,
                    strings,
                    rc,
                    program,
                },
                position,
            )?;
            push_value(stack, locals.len(), value_slot_limit, value, position)?;
        }
        _ => unreachable!("non-own instruction dispatched to own handler"),
    }
    Ok(())
}
