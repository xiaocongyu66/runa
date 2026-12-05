use super::super::Instruction;
use super::super::aggregate::clone_value;
use super::super::cleanup::{release_owned, release_value, retain_value};
use super::super::own::{OwnAllocError, OwnHeap, OwnId, OwnValue};
use super::super::rc::RcHeap;
use super::super::value::{StringPool, Value, arena_err, err, resource_err};
use super::util::{check_value_slot, push_value};
use crate::arena::{Arena, ArenaStage};
use crate::budget::SlotBudget;
use crate::semantic::{TypeDesc, TypeId};
use crate::{BudgetWarning, Error, FunctionTypeInfo, Position, Program};

pub(super) struct Context<'a, 's> {
    pub stack: &'a mut Vec<Value>,
    pub locals: &'a mut [Value],
    pub arena: &'a mut Arena<Value>,
    pub rc: &'a mut RcHeap,
    pub own: &'a mut OwnHeap,
    pub strings: &'a mut StringPool<'s>,
    pub program: &'a Program,
    pub position: Position,
    pub value_slot_limit: usize,
    pub track_refs: bool,
}

pub(super) struct PreparedCall {
    pub function: usize,
    pub arguments: Vec<Value>,
    pub captures: Vec<Value>,
}

pub(super) struct ExecuteContext<'a, 's> {
    pub stack: &'a mut Vec<Value>,
    pub locals: &'a mut Vec<Value>,
    pub frames: &'a mut Vec<super::Frame>,
    pub base: &'a mut usize,
    pub ip: &'a mut usize,
    pub arena: &'a mut Arena<Value>,
    pub rc: &'a mut RcHeap,
    pub own: &'a mut OwnHeap,
    pub strings: &'a mut StringPool<'s>,
    pub program: &'a Program,
    pub position: Position,
    pub value_slot_limit: usize,
    pub track_refs: bool,
    pub slot_budget: &'a mut Option<SlotBudget>,
    pub warning: &'a mut dyn FnMut(BudgetWarning) -> bool,
    pub local_owners: &'a mut Vec<u64>,
}

pub(super) fn dispatch(
    instruction: Instruction<()>,
    context: &mut ExecuteContext<'_, '_>,
) -> Result<(), Error> {
    let ExecuteContext {
        stack,
        locals,
        frames,
        base,
        ip,
        arena,
        rc,
        own,
        strings,
        program,
        position,
        value_slot_limit,
        track_refs,
        slot_budget,
        warning,
        local_owners,
    } = context;
    let position = *position;
    match instruction {
        Instruction::FunctionRef(..) | Instruction::MakeClosure(..) => handle(
            instruction,
            Context {
                stack,
                locals,
                arena,
                rc,
                own,
                strings,
                program,
                position,
                value_slot_limit: *value_slot_limit,
                track_refs: *track_refs,
            },
        ),
        Instruction::CallIndirect(..) => {
            if frames.len() >= super::MAX_CALL_DEPTH {
                return Err(Error::at(
                    crate::ErrorKind::Resource,
                    position,
                    "call stack limit exceeded",
                ));
            }
            let call = prepare_call(
                instruction,
                Context {
                    stack,
                    locals,
                    arena,
                    strings,
                    rc,
                    own,
                    program,
                    position,
                    value_slot_limit: *value_slot_limit,
                    track_refs: *track_refs,
                },
            )?;
            let info = &program.functions[call.function];
            let new_base = locals.len();
            let new_locals_len = new_base
                .checked_add(info.locals)
                .ok_or_else(|| resource_err(position, "VM value slot limit exceeded"))?;
            let callee_root_slots = program
                .region_budgets
                .get(call.function + 1)
                .map_or(info.locals, |summary| summary.root_local_slots);
            let (budget_root, budget_depth) = if let Some(slot_budget) = slot_budget {
                slot_budget.push_frame(callee_root_slots, stack.len(), position, warning)?
            } else {
                (0, 0)
            };
            let caller_owner = arena.current_owner();
            let memory_depth = arena.depth();
            let callee_owner = arena
                .push_scope()
                .map_err(|error| arena_err(position, error))?;
            let string_owner = strings.push_scope()?;
            debug_assert_eq!(callee_owner, string_owner);
            locals.resize(new_locals_len, Value::Int(0));
            local_owners.resize(new_locals_len, callee_owner);
            for (slot, value) in call.arguments.into_iter().enumerate() {
                super::super::cleanup::transfer_value(
                    value,
                    callee_owner,
                    arena,
                    strings,
                    position,
                )?;
                locals[new_base + slot] = value;
            }
            for (index, value) in call.captures.into_iter().enumerate() {
                super::super::cleanup::transfer_value(
                    value,
                    callee_owner,
                    arena,
                    strings,
                    position,
                )?;
                locals[new_base + info.params + index] = value;
            }
            frames.push(super::Frame {
                return_ip: **ip,
                base: **base,
                locals_len: new_base,
                stack_base: stack.len(),
                budget_root,
                budget_depth,
                caller_owner,
                memory_depth,
            });
            **base = new_base;
            **ip = info.entry;
            Ok(())
        }
        _ => unreachable!("non-closure instruction dispatched to closure executor"),
    }
}

fn function_signature(
    program: &Program,
    template: usize,
    position: Position,
) -> Result<&FunctionTypeInfo, Error> {
    program
        .function_types
        .get(template)
        .ok_or_else(|| err(position, "function template index out of bounds"))
}

fn validate_value_signature(
    signature: &FunctionTypeInfo,
    expected_type: TypeId,
    program: &Program,
    position: Position,
) -> Result<(), Error> {
    if signature.value_type != expected_type {
        return Err(err(position, "function value type mismatch"));
    }
    let Some(TypeDesc::Fn { params, result }) = program.types.get(expected_type.0 as usize) else {
        return Err(err(
            position,
            "function value type does not match template signature",
        ));
    };
    if *params != signature.params || *result != signature.result {
        return Err(err(
            position,
            "function value type does not match template signature",
        ));
    }
    Ok(())
}

fn release_values(
    values: impl IntoIterator<Item = Value>,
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

fn release_owned_values(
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

fn reserve_stack_push(
    stack: &mut Vec<Value>,
    locals_len: usize,
    value_slot_limit: usize,
    position: Position,
) -> Result<(), Error> {
    check_value_slot(stack.len(), locals_len, value_slot_limit, position)?;
    stack
        .try_reserve(1)
        .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
}

fn stage_object_copy(
    stage: &mut ArenaStage<Value>,
    fields: &[Value],
    position: Position,
) -> Result<(), Error> {
    let mut copy = Vec::new();
    copy.try_reserve(fields.len())
        .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))?;
    copy.extend_from_slice(fields);
    Arena::stage_object(stage, copy).map_err(|error| arena_err(position, error))
}

pub(super) fn handle(instruction: Instruction<()>, context: Context<'_, '_>) -> Result<(), Error> {
    let Context {
        stack,
        locals,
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
        Instruction::FunctionRef(template, _) => {
            let signature = function_signature(program, template, position)?;
            if signature.is_closure || !signature.captures.is_empty() {
                return Err(err(
                    position,
                    "FunctionRef requires an environment-free top-level function",
                ));
            }
            validate_value_signature(signature, signature.value_type, program, position)?;
            push_value(
                stack,
                locals.len(),
                value_slot_limit,
                Value::Func(template as u64),
                position,
            )?;
        }
        Instruction::MakeClosure(template, count, owned, _) => {
            let signature = function_signature(program, template, position)?;
            if !signature.is_closure {
                return Err(err(position, "MakeClosure requires a closure template"));
            }
            if signature.captures.len() != count || count > stack.len() {
                return Err(err(position, "closure capture count mismatch"));
            }
            let any_owned = signature.captures.iter().any(|capture| capture.own);
            if owned != any_owned {
                return Err(err(position, "closure environment ownership mismatch"));
            }
            validate_value_signature(signature, signature.value_type, program, position)?;
            for (index, capture) in signature.captures.iter().enumerate() {
                if capture.slot != signature.params.len() + index
                    || signature.locals.get(capture.slot) != Some(&capture.ty)
                {
                    return Err(err(position, "closure capture slot layout mismatch"));
                }
            }
            if count == 0 {
                return push_value(
                    stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Func(template as u64),
                    position,
                );
            }

            reserve_stack_push(stack, locals.len(), value_slot_limit, position)?;
            let mut captures = Vec::new();
            captures
                .try_reserve(count)
                .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))?;
            for _ in 0..count {
                captures.push(stack.pop().expect("closure capture count was checked"));
            }
            captures.reverse();

            if !owned {
                if captures.iter().any(|value| matches!(value, Value::Own(_))) {
                    release_values(captures, arena, strings, rc, own, position)?;
                    return Err(err(
                        position,
                        "own values cannot be captured by a borrowed closure",
                    ));
                }
                let mut fields = Vec::new();
                if let Err(error) = fields
                    .try_reserve(count + 1)
                    .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
                {
                    release_values(captures, arena, strings, rc, own, position)?;
                    return Err(error);
                }
                fields.push(Value::Int(template as i64));
                fields.extend(captures);
                let mut stage = match arena.preflight(&[fields.len()]) {
                    Ok(stage) => stage,
                    Err(error) => {
                        release_values(fields, arena, strings, rc, own, position)?;
                        return Err(arena_err(position, error));
                    }
                };
                if let Err(error) = stage_object_copy(&mut stage, &fields, position) {
                    release_values(fields, arena, strings, rc, own, position)?;
                    return Err(error);
                }
                let handle = match arena.commit(stage) {
                    Ok(handles) => handles[0],
                    Err(error) => {
                        release_values(fields, arena, strings, rc, own, position)?;
                        return Err(arena_err(position, error));
                    }
                };
                stack.push(Value::Obj {
                    handle,
                    type_id: signature.value_type,
                });
                return Ok(());
            }

            let mut owned_captures = Vec::new();
            if let Err(error) = owned_captures
                .try_reserve(count)
                .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
            {
                release_values(captures, arena, strings, rc, own, position)?;
                return Err(error);
            }
            let mut remaining = captures.into_iter();
            for capture_meta in &signature.captures {
                let value = remaining.next().expect("closure capture count was checked");
                let converted = if capture_meta.own {
                    let Value::Own(bits) = value else {
                        release_values(
                            std::iter::once(value).chain(remaining),
                            arena,
                            strings,
                            rc,
                            own,
                            position,
                        )?;
                        release_owned_values(owned_captures, arena, strings, rc, own, position)?;
                        return Err(err(position, "owned closure capture must be moved"));
                    };
                    match own.take(OwnId::from_bits(bits)) {
                        Ok(value) => value,
                        Err(error) => {
                            release_values(remaining, arena, strings, rc, own, position)?;
                            release_owned_values(
                                owned_captures,
                                arena,
                                strings,
                                rc,
                                own,
                                position,
                            )?;
                            return Err(error.into_error(position));
                        }
                    }
                } else {
                    match OwnValue::from_value(value, arena, strings, program, position) {
                        Ok(value) => value,
                        Err(error) => {
                            release_values(
                                std::iter::once(value).chain(remaining),
                                arena,
                                strings,
                                rc,
                                own,
                                position,
                            )?;
                            release_owned_values(
                                owned_captures,
                                arena,
                                strings,
                                rc,
                                own,
                                position,
                            )?;
                            return Err(error);
                        }
                    }
                };
                owned_captures.push(converted);
            }
            let environment = OwnValue::ClosureEnv {
                template,
                captures: owned_captures,
            };
            let id = match own.try_alloc(environment, signature.value_type) {
                Ok(id) => id,
                Err(OwnAllocError { error, value }) => {
                    release_owned(value, arena, strings, rc, own, position)?;
                    return Err(error.into_error(position));
                }
            };
            stack.push(Value::Own(id.bits()));
        }
        _ => unreachable!("non-closure instruction dispatched to closure handler"),
    }
    let _ = track_refs;
    Ok(())
}

fn clone_capture(
    value: Value,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    rc: &mut RcHeap,
    own: &mut OwnHeap,
    position: Position,
) -> Result<Value, Error> {
    let cloned = clone_value(value, arena, strings, position)?;
    if let Err(error) = retain_value(cloned, arena, rc, position) {
        release_value(cloned, arena, strings, rc, own, position)?;
        return Err(error);
    }
    Ok(cloned)
}

fn validate_call_signature(
    signature: &FunctionTypeInfo,
    expected_type: TypeId,
    argc: usize,
    program: &Program,
    position: Position,
) -> Result<(), Error> {
    validate_value_signature(signature, expected_type, program, position)?;
    if signature.params.len() != argc {
        return Err(err(position, "indirect call argument count mismatch"));
    }
    Ok(())
}

pub(super) fn prepare_call(
    instruction: Instruction<()>,
    context: Context<'_, '_>,
) -> Result<PreparedCall, Error> {
    let Instruction::CallIndirect(type_id, argc, _) = instruction else {
        unreachable!("non-call instruction dispatched to indirect call preparation");
    };
    let Context {
        stack,
        locals,
        arena,
        rc,
        own,
        strings,
        program,
        position,
        value_slot_limit,
        track_refs: _,
    } = context;
    let expected_type = TypeId(
        u32::try_from(type_id).map_err(|_| err(position, "function type id out of bounds"))?,
    );
    let Some(TypeDesc::Fn { params, .. }) = program.types.get(type_id) else {
        return Err(err(position, "CallIndirect requires function type"));
    };
    if params.len() != argc {
        return Err(err(position, "indirect call argument count mismatch"));
    }
    let required = argc
        .checked_add(1)
        .ok_or_else(|| resource_err(position, "indirect call operand count overflow"))?;
    if required > stack.len() {
        return Err(err(position, "verified indirect call stack underflow"));
    }
    let mut arguments = Vec::new();
    arguments
        .try_reserve(argc)
        .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))?;
    for _ in 0..argc {
        arguments.push(stack.pop().expect("indirect call arity was checked"));
    }
    arguments.reverse();
    let callee = stack
        .pop()
        .ok_or_else(|| err(position, "verified indirect call stack underflow"))?;

    let (function, captures) = match callee {
        Value::Func(template) => {
            let template = usize::try_from(template)
                .map_err(|_| err(position, "function template index out of bounds"))?;
            let signature = match function_signature(program, template, position) {
                Ok(signature) => signature,
                Err(error) => {
                    release_values(arguments, arena, strings, rc, own, position)?;
                    return Err(error);
                }
            };
            if let Err(error) =
                validate_call_signature(signature, expected_type, argc, program, position)
            {
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(error);
            }
            if signature.is_closure && !signature.captures.is_empty() {
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(err(
                    position,
                    "closure function value requires an environment",
                ));
            }
            (template, Vec::new())
        }
        Value::Obj { handle, type_id } => {
            if type_id != expected_type {
                release_values(arguments, arena, strings, rc, own, position)?;
                release_value(callee, arena, strings, rc, own, position)?;
                return Err(err(position, "indirect call callee type mismatch"));
            }
            let source = match arena.get(handle) {
                Some(source) => source,
                None => {
                    release_values(arguments, arena, strings, rc, own, position)?;
                    release_value(callee, arena, strings, rc, own, position)?;
                    return Err(err(position, "invalid closure object handle"));
                }
            };
            let mut fields = Vec::new();
            if let Err(error) = fields
                .try_reserve(source.len())
                .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
            {
                release_values(arguments, arena, strings, rc, own, position)?;
                release_value(callee, arena, strings, rc, own, position)?;
                return Err(error);
            }
            fields.extend_from_slice(source);
            let Value::Int(template) = fields.first().copied().unwrap_or(Value::Int(-1)) else {
                release_values(arguments, arena, strings, rc, own, position)?;
                release_value(callee, arena, strings, rc, own, position)?;
                return Err(err(position, "invalid closure template tag"));
            };
            let template = match usize::try_from(template) {
                Ok(template) => template,
                Err(_) => {
                    release_values(arguments, arena, strings, rc, own, position)?;
                    release_value(callee, arena, strings, rc, own, position)?;
                    return Err(err(position, "function template index out of bounds"));
                }
            };
            let signature = match function_signature(program, template, position) {
                Ok(signature) => signature,
                Err(error) => {
                    release_values(arguments, arena, strings, rc, own, position)?;
                    release_value(callee, arena, strings, rc, own, position)?;
                    return Err(error);
                }
            };
            if !signature.is_closure
                || signature.value_type != expected_type
                || fields.len() != signature.captures.len() + 1
            {
                release_values(arguments, arena, strings, rc, own, position)?;
                release_value(callee, arena, strings, rc, own, position)?;
                return Err(err(position, "closure object metadata mismatch"));
            }
            if let Err(error) =
                validate_call_signature(signature, expected_type, argc, program, position)
            {
                release_values(arguments, arena, strings, rc, own, position)?;
                release_value(callee, arena, strings, rc, own, position)?;
                return Err(error);
            }
            let mut captures = Vec::new();
            if let Err(error) = captures
                .try_reserve(signature.captures.len())
                .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
            {
                release_values(arguments, arena, strings, rc, own, position)?;
                release_value(callee, arena, strings, rc, own, position)?;
                return Err(error);
            }
            for (value, capture) in fields.into_iter().skip(1).zip(signature.captures.iter()) {
                if capture.own && !matches!(value, Value::Own(_)) {
                    // 语义层拒绝 own 捕获进入 Ref；这里把字节码破坏的不变量
                    // 反映为闭包级诊断，而不是推迟到 OwnIndex 的深层错误。
                    let mut collected = captures;
                    collected.push(value);
                    release_values(collected, arena, strings, rc, own, position)?;
                    release_values(arguments, arena, strings, rc, own, position)?;
                    release_value(callee, arena, strings, rc, own, position)?;
                    return Err(err(
                        position,
                        "closure object carries a non-own value in an own capture slot",
                    ));
                }
                match clone_capture(value, arena, strings, rc, own, position) {
                    Ok(value) => captures.push(value),
                    Err(error) => {
                        release_values(captures, arena, strings, rc, own, position)?;
                        release_values(arguments, arena, strings, rc, own, position)?;
                        release_value(callee, arena, strings, rc, own, position)?;
                        return Err(error);
                    }
                }
            }
            if let Err(error) = release_value(callee, arena, strings, rc, own, position) {
                release_values(captures, arena, strings, rc, own, position)?;
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(error);
            }
            (template, captures)
        }
        Value::Own(bits) => {
            let id = OwnId::from_bits(bits);
            let type_mismatch = match own.type_id(id) {
                Ok(actual_type) => actual_type != expected_type,
                Err(_) => true,
            };
            if type_mismatch {
                let cleanup = match own.take(id) {
                    Ok(value) => release_owned(value, arena, strings, rc, own, position),
                    Err(error) => Err(error.into_error(position)),
                };
                release_values(arguments, arena, strings, rc, own, position)?;
                return match cleanup {
                    Ok(()) => Err(err(position, "indirect call callee type mismatch")),
                    Err(error) => Err(error),
                };
            }
            let payload = match own.take(id) {
                Ok(payload) => payload,
                Err(error) => {
                    release_values(arguments, arena, strings, rc, own, position)?;
                    return Err(error.into_error(position));
                }
            };
            let OwnValue::ClosureEnv {
                template,
                captures: owned_captures,
            } = payload
            else {
                release_owned(payload, arena, strings, rc, own, position)?;
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(err(position, "owned indirect callee is not a closure"));
            };
            let signature = match function_signature(program, template, position) {
                Ok(signature) => signature,
                Err(error) => {
                    release_owned(
                        OwnValue::ClosureEnv {
                            template,
                            captures: owned_captures,
                        },
                        arena,
                        strings,
                        rc,
                        own,
                        position,
                    )?;
                    release_values(arguments, arena, strings, rc, own, position)?;
                    return Err(error);
                }
            };
            if !signature.is_closure
                || signature.value_type != expected_type
                || signature.captures.len() != owned_captures.len()
            {
                release_owned(
                    OwnValue::ClosureEnv {
                        template,
                        captures: owned_captures,
                    },
                    arena,
                    strings,
                    rc,
                    own,
                    position,
                )?;
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(err(position, "owned closure metadata mismatch"));
            }
            if let Err(error) =
                validate_call_signature(signature, expected_type, argc, program, position)
            {
                release_owned(
                    OwnValue::ClosureEnv {
                        template,
                        captures: owned_captures,
                    },
                    arena,
                    strings,
                    rc,
                    own,
                    position,
                )?;
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(error);
            }
            let mut captures = Vec::new();
            if let Err(error) = captures
                .try_reserve(owned_captures.len())
                .map_err(|error| resource_err(position, &format!("allocation failed: {error}")))
            {
                release_owned_values(owned_captures, arena, strings, rc, own, position)?;
                release_values(arguments, arena, strings, rc, own, position)?;
                return Err(error);
            }
            let mut remaining = owned_captures.into_iter();
            for capture_meta in &signature.captures {
                let value = remaining
                    .next()
                    .expect("owned closure capture count was checked");
                if capture_meta.own {
                    match own.try_alloc(value, capture_meta.ty) {
                        Ok(id) => captures.push(Value::Own(id.bits())),
                        Err(OwnAllocError { error, value }) => {
                            release_owned(value, arena, strings, rc, own, position)?;
                            release_owned_values(remaining, arena, strings, rc, own, position)?;
                            release_values(captures, arena, strings, rc, own, position)?;
                            release_values(arguments, arena, strings, rc, own, position)?;
                            return Err(error.into_error(position));
                        }
                    }
                } else {
                    match value.into_value(arena, strings, rc, own, program, position) {
                        Ok(value) => captures.push(value),
                        Err(error) => {
                            release_owned_values(remaining, arena, strings, rc, own, position)?;
                            release_values(captures, arena, strings, rc, own, position)?;
                            release_values(arguments, arena, strings, rc, own, position)?;
                            return Err(error);
                        }
                    }
                }
            }
            (template, captures)
        }
        other => {
            release_values(arguments, arena, strings, rc, own, position)?;
            release_value(other, arena, strings, rc, own, position)?;
            return Err(err(position, "indirect call requires a function value"));
        }
    };

    let Some(info) = program.functions.get(function) else {
        release_values(captures, arena, strings, rc, own, position)?;
        release_values(arguments, arena, strings, rc, own, position)?;
        return Err(err(position, "function template index out of bounds"));
    };
    if info
        .params
        .checked_add(captures.len())
        .is_none_or(|slots| slots > info.locals)
    {
        release_values(captures, arena, strings, rc, own, position)?;
        release_values(arguments, arena, strings, rc, own, position)?;
        return Err(err(position, "closure capture slot layout mismatch"));
    }
    let Some(new_locals_len) = locals.len().checked_add(info.locals) else {
        release_values(captures, arena, strings, rc, own, position)?;
        release_values(arguments, arena, strings, rc, own, position)?;
        return Err(resource_err(position, "VM value slot limit exceeded"));
    };
    let Some(total_slots) = new_locals_len.checked_add(stack.len()) else {
        release_values(captures, arena, strings, rc, own, position)?;
        release_values(arguments, arena, strings, rc, own, position)?;
        return Err(resource_err(position, "VM value slot limit exceeded"));
    };
    if program.version != crate::bytecode::V8 && total_slots > value_slot_limit {
        release_values(captures, arena, strings, rc, own, position)?;
        release_values(arguments, arena, strings, rc, own, position)?;
        return Err(resource_err(position, "VM value slot limit exceeded"));
    }
    Ok(PreparedCall {
        function,
        arguments,
        captures,
    })
}

#[cfg(test)]
#[path = "closure_tests.rs"]
mod tests;
