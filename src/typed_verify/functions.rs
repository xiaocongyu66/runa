use super::TypedOp;
use super::state::{FrameState, StepContext, invalid, push};
use crate::semantic::{TypeDesc, TypeId};
use crate::{Error, FunctionTypeInfo};

fn checked_type(raw: usize, context: &StepContext<'_>) -> Result<TypeId, Error> {
    let ty = TypeId(u32::try_from(raw).map_err(|_| invalid("function type id out of bounds"))?);
    if ty.0 as usize >= context.types.len() {
        return Err(invalid("function type id out of bounds"));
    }
    Ok(ty)
}

fn function_value_type(signature: &FunctionTypeInfo, types: &[TypeDesc]) -> Result<TypeId, Error> {
    let value = signature.value_type;
    let Some(TypeDesc::Fn { params, result }) = types.get(value.0 as usize) else {
        return Err(invalid(
            "function value type does not match template signature",
        ));
    };
    if *params != signature.params || *result != signature.result {
        return Err(invalid(
            "function value type does not match template signature",
        ));
    }
    Ok(value)
}

fn require_value_template(signature: &FunctionTypeInfo) -> Result<(), Error> {
    if signature.result_own || signature.param_owns.iter().any(|own| *own) {
        return Err(invalid(
            "function values cannot use own parameters or results",
        ));
    }
    Ok(())
}

pub(super) fn validate_function_metadata(
    version: u16,
    types: &[TypeDesc],
    signatures: &[FunctionTypeInfo],
) -> Result<(), Error> {
    if !matches!(version, crate::bytecode::V7 | crate::bytecode::V8) {
        if types.iter().any(|ty| matches!(ty, TypeDesc::Fn { .. })) {
            return Err(invalid("function types require V7"));
        }
        return Ok(());
    }
    for signature in signatures {
        if version == crate::bytecode::V8
            && !signature.is_closure
            && !matches!(
                types.get(signature.value_type.0 as usize),
                Some(TypeDesc::Fn { .. })
            )
        {
            continue;
        }
        function_value_type(signature, types)?;
        if !signature.is_closure && !signature.captures.is_empty() {
            return Err(invalid("top-level function cannot declare captures"));
        }
        if signature.is_closure
            && (signature.result_own
                || signature.param_owns.iter().any(|own| *own)
                || signature.local_owns.len() != signature.locals.len())
        {
            return Err(invalid(
                "closure template cannot use own parameters or results",
            ));
        }
        for (index, capture) in signature.captures.iter().enumerate() {
            let slot = signature.params.len() + index;
            if capture.slot != slot
                || signature.locals.get(slot) != Some(&capture.ty)
                || signature.local_owns.get(slot) != Some(&capture.own)
                || capture.ty.0 as usize >= types.len()
            {
                return Err(invalid("invalid closure capture metadata"));
            }
        }
    }
    Ok(())
}

pub(super) fn step_function(
    op: TypedOp,
    state: &mut FrameState,
    context: &StepContext<'_>,
) -> Result<(), Error> {
    if !matches!(context.version, crate::bytecode::V7 | crate::bytecode::V8) {
        return Err(invalid("function operations require V7"));
    }
    match op {
        TypedOp::FunctionRef { template } => {
            let signature = context
                .signatures
                .get(template)
                .ok_or_else(|| invalid("function template index out of bounds"))?;
            if signature.is_closure || !signature.captures.is_empty() {
                return Err(invalid(
                    "FunctionRef requires an environment-free top-level function",
                ));
            }
            require_value_template(signature)?;
            let ty = function_value_type(signature, context.types)?;
            push(state, ty);
        }
        TypedOp::MakeClosure {
            template,
            count,
            own,
        } => {
            let signature = context
                .signatures
                .get(template)
                .ok_or_else(|| invalid("closure template index out of bounds"))?;
            if !signature.is_closure {
                return Err(invalid("MakeClosure requires a closure template"));
            }
            require_value_template(signature)?;
            if signature.captures.len() != count || count > state.stack.len() {
                return Err(invalid("closure capture count mismatch"));
            }
            let ty = function_value_type(signature, context.types)?;
            let base = state.stack.len() - count;
            for (index, capture) in signature.captures.iter().enumerate() {
                let actual = state.stack[base + index];
                if actual.ty != capture.ty || actual.owned != capture.own {
                    return Err(invalid("closure capture type or ownership mismatch"));
                }
                let slot = signature.params.len() + index;
                if capture.slot != slot || signature.locals.get(slot) != Some(&capture.ty) {
                    return Err(invalid("closure capture slot layout mismatch"));
                }
            }
            // Owned captures move out of their source bindings. Compiler lowering
            // uses OwnMove before MakeClosure; the environment itself is owned iff
            // at least one capture is owned.
            let any_owned = signature.captures.iter().any(|capture| capture.own);
            if own != any_owned {
                return Err(invalid("closure environment ownership mismatch"));
            }
            state.stack.truncate(base);
            state
                .stack
                .push(super::state::StackValue { ty, owned: own });
        }
        TypedOp::CallIndirect { type_id, argc } => {
            let callee_ty = checked_type(type_id, context)?;
            let TypeDesc::Fn { params, result } = context
                .types
                .get(callee_ty.0 as usize)
                .ok_or_else(|| invalid("function type id out of bounds"))?
            else {
                return Err(invalid("CallIndirect requires function type"));
            };
            let required = argc
                .checked_add(1)
                .ok_or_else(|| invalid("indirect call operand count overflow"))?;
            if params.len() != argc || required > state.stack.len() {
                return Err(invalid("invalid indirect call argument stack effect"));
            }
            let base = state.stack.len() - argc - 1;
            let callee = state.stack[base];
            if callee.ty != callee_ty {
                return Err(invalid("indirect call callee type mismatch"));
            }
            for (index, param) in params.iter().enumerate() {
                let actual = state.stack[base + 1 + index];
                if actual.ty != *param || actual.owned {
                    return Err(invalid("indirect call argument type or ownership mismatch"));
                }
            }
            state.stack.truncate(base);
            // Both the callee value (including an owned closure environment) and
            // all arguments are consumed; closure results are always borrowed.
            push(state, *result);
        }
        _ => return Err(invalid("not a function operation")),
    }
    Ok(())
}
