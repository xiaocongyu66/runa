use super::state::{FrameState, LocalState, StepContext, invalid, pop, pop_any, pop_unowned, push};
use crate::Error;
use crate::semantic::{TypeDesc, TypeId};

fn type_id(raw: usize) -> Result<TypeId, Error> {
    Ok(TypeId(
        u32::try_from(raw).map_err(|_| invalid("reference type id out of bounds"))?,
    ))
}

fn checked_type(raw: usize, types: &[TypeDesc]) -> Result<TypeId, Error> {
    let id = type_id(raw)?;
    if id.0 as usize >= types.len() {
        return Err(invalid("reference type id out of bounds"));
    }
    Ok(id)
}

pub(super) fn step_reference(
    op: super::TypedOp,
    state: &mut FrameState,
    context: &StepContext<'_>,
) -> Result<(), Error> {
    use super::TypedOp;
    let StepContext { types, .. } = *context;
    match op {
        TypedOp::RefNew { result_type: raw } => {
            let result = checked_type(raw, types)?;
            let TypeDesc::Ref(item) = types.get(result.0 as usize).unwrap() else {
                return Err(invalid("RefNew requires Ref type"));
            };
            // RefNew consumes its pointee, including an exclusively owned value.
            pop_any(state, *item)?;
            push(state, result);
        }
        TypedOp::RefGet { result_type: raw } => {
            let result = checked_type(raw, types)?;
            let TypeDesc::Result { ok, err } = types.get(result.0 as usize).unwrap() else {
                return Err(invalid("RefGet requires Result type"));
            };
            let reference = pop_unowned(state)?;
            if types.get(reference.ty.0 as usize) != Some(&TypeDesc::Ref(*ok)) || *err != TypeId(2)
            {
                return Err(invalid("RefGet operand or result type mismatch"));
            }
            push(state, result);
        }
        TypedOp::RefSet { result_type: raw } => {
            let result = checked_type(raw, types)?;
            let TypeDesc::Result { ok, err } = types.get(result.0 as usize).unwrap() else {
                return Err(invalid("RefSet requires Result type"));
            };
            // RefSet takes ownership of its value, but the receiver is borrowed.
            let value = pop_any(state, *ok)?;
            let reference = pop_unowned(state)?;
            if types.get(reference.ty.0 as usize) != Some(&TypeDesc::Ref(*ok))
                || *ok != value.ty
                || *err != TypeId(2)
            {
                return Err(invalid("RefSet operand or result type mismatch"));
            }
            push(state, result);
        }
        TypedOp::WeakDowngrade { result_type: raw } => {
            let result = checked_type(raw, types)?;
            let TypeDesc::WeakRef(item) = types.get(result.0 as usize).unwrap() else {
                return Err(invalid("WeakDowngrade requires WeakRef type"));
            };
            let reference = pop_unowned(state)?;
            if types.get(reference.ty.0 as usize) != Some(&TypeDesc::Ref(*item)) {
                return Err(invalid("WeakDowngrade operand type mismatch"));
            }
            push(state, result);
        }
        TypedOp::WeakUpgrade { result_type: raw } => {
            let result = checked_type(raw, types)?;
            let TypeDesc::Option(reference) = types.get(result.0 as usize).unwrap() else {
                return Err(invalid("WeakUpgrade requires Option type"));
            };
            let TypeDesc::Ref(inner) = types.get(reference.0 as usize).unwrap() else {
                return Err(invalid("WeakUpgrade Option payload must be Ref"));
            };
            let weak = pop_unowned(state)?;
            if types.get(weak.ty.0 as usize) != Some(&TypeDesc::WeakRef(*inner)) {
                return Err(invalid("WeakUpgrade operand or result type mismatch"));
            }
            push(state, result);
        }
        TypedOp::OptionIsSome => {
            let option = pop_unowned(state)?;
            if !matches!(types.get(option.ty.0 as usize), Some(TypeDesc::Option(_))) {
                return Err(invalid("OptionIsSome requires Option"));
            }
            push(state, TypeId(1));
        }
        TypedOp::OptionPayload { option_type: raw } => {
            let option = checked_type(raw, types)?;
            let TypeDesc::Option(item) = types.get(option.0 as usize).unwrap() else {
                return Err(invalid("OptionPayload requires Option type"));
            };
            pop(state, option)?;
            push(state, *item);
        }
        TypedOp::Pop => {
            pop_unowned(state)?;
        }
        TypedOp::DropSlot(slot) => {
            let local = state
                .locals
                .get_mut(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            *local = LocalState::Dropped;
        }
        _ => return Err(invalid("not a reference operation")),
    }
    Ok(())
}
