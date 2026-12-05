use super::aggregate::{
    MutationContext, TypeLayout, apply_mutation, decode_mutation_path, values_equal,
};
use super::cleanup::{
    clone_value_owned, release_locals, release_value, retain_value, transfer_value,
};
use super::native::{native_join, native_length, native_slice, native_split};
use super::own::OwnHeap;
use super::value::{
    StringPool, Value, arena_err, err, finish_entry, host_io_err, inline_string, resource_err,
    write_object,
};
use super::{Instruction, RcHeap, RcId};
use crate::arena::Arena;
use crate::budget::{
    Budget, BudgetScopeKind, BudgetState, BudgetWarning, MemoryAuthority, MemoryLedger, RunReport,
    SlotBudget,
};
use crate::{Error, Position, Program};
use std::io::Write;

mod closure;
mod own;
mod references;
mod util;

use util::{add_values, check_value_slot, int_bin, int_pair, pop_int, push_value};

/// Maximum number of nested user-function calls at once.
const MAX_CALL_DEPTH: usize = 1024;

struct Frame {
    return_ip: usize,
    base: usize,
    locals_len: usize,
    stack_base: usize,
    budget_root: usize,
    budget_depth: usize,
    caller_owner: u64,
    memory_depth: usize,
}

pub(super) struct ExecutionConfig {
    pub value_slot_limit: usize,
    pub arena_byte_limit: u64,
    pub rc_byte_limit: u64,
    pub own_byte_limit: u64,
    pub budget: Budget,
    pub legacy: bool,
}

pub(super) fn run_impl<W: Write>(
    program: &Program,
    output: &mut W,
    config: &ExecutionConfig,
    warning: &mut dyn FnMut(BudgetWarning) -> bool,
) -> Result<RunReport, Error> {
    let value_slot_limit = if program.version == crate::bytecode::V8 {
        usize::MAX
    } else {
        config.value_slot_limit
    };
    let arena_byte_limit = config.arena_byte_limit;
    let rc_byte_limit = config.rc_byte_limit;
    let own_byte_limit = config.own_byte_limit;
    let mut budget = BudgetState::new(config.budget, config.legacy)?;
    // The legacy wrappers never configured a shared total, so each pool keeps
    // enforcing its own limit. `run_with_budget` gets one run-wide ledger that
    // is the only authority for every managed allocation.
    let authority = if config.legacy {
        MemoryAuthority::pools()
    } else {
        MemoryAuthority::shared(MemoryLedger::new(config.budget.memory))
    };
    let soft_ledger = authority.ledger().cloned();
    let mut stack: Vec<Value> = Vec::new();
    let scoped = program.version == crate::bytecode::V8;
    let mut arena = (if scoped {
        Arena::<Value>::new_scoped(arena_byte_limit)
    } else {
        Arena::<Value>::new(arena_byte_limit)
    })
    .with_memory_ledger(authority.clone());
    let mut strings = StringPool::with_memory_ledger(
        &program.constants,
        arena_byte_limit,
        scoped,
        authority.clone(),
    );
    let mut rc = RcHeap::with_memory_ledger(rc_byte_limit, authority.clone());
    let mut own = OwnHeap::with_memory_ledger(own_byte_limit, authority);
    let track_refs = matches!(
        program.version,
        crate::bytecode::V5 | crate::bytecode::V6 | crate::bytecode::V7 | crate::bytecode::V8
    );
    let initial_slots = program
        .entry_function
        .map(|entry| &program.functions[entry].locals)
        .copied()
        .unwrap_or(program.locals);
    if initial_slots > value_slot_limit {
        return Err(resource_err(
            Position { line: 1, column: 1 },
            "VM value slot limit exceeded",
        ));
    }
    let mut locals = vec![Value::Int(0); initial_slots];
    let root_region = program.entry_function.map_or(0, |entry| entry + 1);
    let root_local_slots = program
        .region_budgets
        .get(root_region)
        .map_or(initial_slots, |summary| summary.root_local_slots);
    let root_owner = arena.current_owner();
    let mut local_owners = vec![root_owner; initial_slots];
    let mut slot_budget = if program.version == crate::bytecode::V8 {
        Some(SlotBudget::new(
            budget.config.stack,
            root_local_slots,
            if program.entry_function.is_some() {
                BudgetScopeKind::Function
            } else {
                BudgetScopeKind::Run
            },
            warning,
        )?)
    } else {
        None
    };
    let mut frames: Vec<Frame> = Vec::new();
    let mut base = 0usize;
    let mut ip = program
        .entry_function
        .map_or(0, |entry| program.functions[entry].entry);
    loop {
        let ins = program.code[ip];
        let position = program.positions[ip];
        budget.check_time(position, warning)?;
        // The memory soft warning only exists for a shared run; legacy runs have
        // no ledger and no warning channel to consult.
        if let Some(ledger) = &soft_ledger {
            ledger.check_soft(position, warning)?;
        }
        let structural = matches!(
            ins,
            Instruction::EnterScope(..)
                | Instruction::ExitScope(..)
                | Instruction::UnwindScopes(..)
        );
        if !structural {
            budget.begin_batch(position, warning)?;
            budget.finish_instruction();
        }
        ip += 1;
        match ins {
            Instruction::Call(function, argc, _) => {
                let info = &program.functions[function];
                if frames.len() >= MAX_CALL_DEPTH {
                    return Err(Error::at(
                        crate::ErrorKind::Resource,
                        position,
                        "call stack limit exceeded",
                    ));
                }
                let new_base = locals.len();
                let new_locals_len = new_base
                    .checked_add(info.locals)
                    .ok_or_else(|| resource_err(position, "VM value slot limit exceeded"))?;
                let after_argument_transfer = stack
                    .len()
                    .checked_sub(argc)
                    .ok_or_else(|| err(position, "verified call argument stack underflow"))?;
                let total_slots = new_locals_len
                    .checked_add(after_argument_transfer)
                    .ok_or_else(|| resource_err(position, "VM value slot limit exceeded"))?;
                if program.version != crate::bytecode::V8 && total_slots > value_slot_limit {
                    return Err(resource_err(position, "VM value slot limit exceeded"));
                }
                let callee_root_slots = program
                    .region_budgets
                    .get(function + 1)
                    .map_or(info.locals, |summary| summary.root_local_slots);
                let (budget_root, budget_depth) = if let Some(slot_budget) = &mut slot_budget {
                    slot_budget.push_frame(
                        callee_root_slots,
                        after_argument_transfer,
                        position,
                        warning,
                    )?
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
                for slot in (0..argc).rev() {
                    let value = stack.pop().unwrap();
                    transfer_value(value, callee_owner, &mut arena, &mut strings, position)?;
                    locals[new_base + slot] = value;
                }
                frames.push(Frame {
                    return_ip: ip,
                    base,
                    locals_len: new_base,
                    stack_base: after_argument_transfer,
                    budget_root,
                    budget_depth,
                    caller_owner,
                    memory_depth,
                });
                base = new_base;
                ip = info.entry;
            }
            Instruction::EnterScope(scope_id, local_base, local_slots, _) => {
                if let Some(slot_budget) = &mut slot_budget {
                    slot_budget.enter(scope_id, local_slots, stack.len(), position, warning)?;
                }
                let start = base
                    .checked_add(local_base)
                    .ok_or_else(|| resource_err(position, "scope local slot range overflow"))?;
                let end = start
                    .checked_add(local_slots)
                    .ok_or_else(|| resource_err(position, "scope local slot range overflow"))?;
                let owner = arena
                    .push_scope()
                    .map_err(|error| arena_err(position, error))?;
                let string_owner = strings.push_scope()?;
                debug_assert_eq!(owner, string_owner);
                local_owners
                    .get_mut(start..end)
                    .ok_or_else(|| err(position, "scope local slot range out of bounds"))?
                    .fill(owner);
            }
            Instruction::ExitScope(scope_id, _) => {
                if let Some(slot_budget) = &mut slot_budget {
                    slot_budget.exit(scope_id, position)?;
                }
                arena
                    .exit_scope()
                    .map_err(|error| arena_err(position, error))?;
                strings.exit_scope(position)?;
            }
            Instruction::UnwindScopes(target_depth, _) => {
                if let Some(slot_budget) = &mut slot_budget {
                    slot_budget.unwind_explicit(target_depth, position)?;
                }
                let root_depth = frames.last().map_or(1, |frame| frame.memory_depth + 1);
                let memory_target = root_depth
                    .checked_add(target_depth)
                    .ok_or_else(|| resource_err(position, "scope unwind depth overflow"))?;
                arena
                    .unwind_to(memory_target)
                    .map_err(|error| arena_err(position, error))?;
                strings.unwind_to(memory_target, position)?;
            }
            Instruction::Return => {
                let value = stack.pop().unwrap();
                let Some(frame) = frames.pop() else {
                    if track_refs {
                        release_locals(
                            &mut locals,
                            &mut arena,
                            &mut strings,
                            &mut rc,
                            &mut own,
                            position,
                        )?;
                        for temporary in &stack {
                            release_value(
                                *temporary,
                                &mut arena,
                                &mut strings,
                                &mut rc,
                                &mut own,
                                position,
                            )?;
                        }
                    }
                    stack.clear();
                    let result = finish_entry(value, program, &arena, &strings, position);
                    if track_refs
                        && let Err(error) = release_value(
                            value,
                            &mut arena,
                            &mut strings,
                            &mut rc,
                            &mut own,
                            position,
                        )
                        && result.is_ok()
                    {
                        return Err(error);
                    }
                    return result.map(|()| budget.report());
                };
                transfer_value(
                    value,
                    frame.caller_owner,
                    &mut arena,
                    &mut strings,
                    position,
                )?;
                if track_refs {
                    for temporary in stack.drain(frame.stack_base..) {
                        release_value(
                            temporary,
                            &mut arena,
                            &mut strings,
                            &mut rc,
                            &mut own,
                            position,
                        )?;
                    }
                    release_locals(
                        &mut locals[frame.locals_len..],
                        &mut arena,
                        &mut strings,
                        &mut rc,
                        &mut own,
                        position,
                    )?;
                }
                arena
                    .unwind_to(frame.memory_depth)
                    .map_err(|error| arena_err(position, error))?;
                strings.unwind_to(frame.memory_depth, position)?;
                if let Some(slot_budget) = &mut slot_budget {
                    slot_budget.restore_frame(frame.budget_root, frame.budget_depth);
                }
                stack.truncate(frame.stack_base);
                locals.truncate(frame.locals_len);
                local_owners.truncate(frame.locals_len);
                base = frame.base;
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
                ip = frame.return_ip;
            }
            Instruction::Halt => {
                if track_refs {
                    release_locals(
                        &mut locals,
                        &mut arena,
                        &mut strings,
                        &mut rc,
                        &mut own,
                        position,
                    )?;
                    for temporary in &stack {
                        release_value(
                            *temporary,
                            &mut arena,
                            &mut strings,
                            &mut rc,
                            &mut own,
                            position,
                        )?;
                    }
                }
                return Ok(budget.report());
            }
            Instruction::Int(n) => push_value(
                &mut stack,
                locals.len(),
                value_slot_limit,
                Value::Int(n),
                position,
            )?,
            Instruction::Bool(b) => push_value(
                &mut stack,
                locals.len(),
                value_slot_limit,
                Value::Bool(b),
                position,
            )?,
            Instruction::Str(i) => {
                let value = program
                    .constants
                    .get(i)
                    .ok_or_else(|| err(position, "string constant index out of bounds"))?;
                let index = inline_string(value).unwrap_or(i);
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Str(index),
                    position,
                )?;
            }
            Instruction::Load(i) => {
                let value = *locals
                    .get(base + i)
                    .ok_or_else(|| err(position, "local index out of bounds"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let value = match value {
                    Value::Obj { .. } => {
                        clone_value_owned(value, &mut arena, &mut strings, &mut rc, position)?
                    }
                    Value::Ref(_) | Value::WeakRef(_) => {
                        retain_value(value, &arena, &mut rc, position)?;
                        value
                    }
                    Value::Str(index) => Value::Str(strings.clone_string(index, position)?),
                    Value::Int(_) | Value::Bool(_) | Value::Func(_) => value,
                    Value::Own(_) => {
                        return Err(err(position, "own values require an explicit move"));
                    }
                };
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::AddLocalsTo(dst, a, b, _) => {
                let a = locals[base + a];
                let b = locals[base + b];
                let value = add_values(a, b, position)?;
                locals[base + dst] = value;
            }
            Instruction::AddLocalImmediateTo(dst, src, immediate, _) => {
                let a = locals[base + src];
                let b = Value::Int(immediate);
                let value = add_values(a, b, position)?;
                locals[base + dst] = value;
            }
            Instruction::ArrayNew(type_id, count, _) => {
                if !matches!(
                    program.types.get(type_id),
                    Some(crate::semantic::TypeDesc::Array(_))
                ) {
                    return Err(err(position, "invalid array type metadata"));
                }
                if count > stack.len() {
                    return Err(err(position, "verified array stack underflow"));
                }
                let start = stack.len() - count;
                let values = stack[start..].to_vec();
                if values.iter().any(|value| matches!(value, Value::Own(_))) {
                    return Err(err(position, "own values cannot be embedded in an array"));
                }
                if stack.len() - count + 1 + locals.len() > value_slot_limit {
                    return Err(resource_err(position, "VM value slot limit exceeded"));
                }
                let mut stage = arena
                    .preflight(&[count])
                    .map_err(|e| arena_err(position, e))?;
                Arena::stage_object(&mut stage, values).map_err(|e| arena_err(position, e))?;
                let handle = arena.commit(stage).map_err(|e| arena_err(position, e))?[0];
                stack.truncate(start);
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Obj {
                        handle,
                        type_id: crate::semantic::TypeId(type_id as u32),
                    },
                    position,
                )?;
            }
            Instruction::RecordNew(record_id, count, _) => {
                if !matches!(program.types.get(3 + record_id), Some(crate::semantic::TypeDesc::Record(id)) if id.0 as usize == record_id)
                {
                    return Err(err(position, "invalid record type metadata"));
                }
                if count > stack.len() {
                    return Err(err(position, "verified record stack underflow"));
                }
                let start = stack.len() - count;
                let values = stack[start..].to_vec();
                if values.iter().any(|value| matches!(value, Value::Own(_))) {
                    return Err(err(position, "own values cannot be embedded in a record"));
                }
                if stack.len() - count + 1 + locals.len() > value_slot_limit {
                    return Err(resource_err(position, "VM value slot limit exceeded"));
                }
                let mut stage = arena
                    .preflight(&[count])
                    .map_err(|e| arena_err(position, e))?;
                Arena::stage_object(&mut stage, values).map_err(|e| arena_err(position, e))?;
                let handle = arena.commit(stage).map_err(|e| arena_err(position, e))?[0];
                stack.truncate(start);
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Obj {
                        handle,
                        type_id: crate::semantic::TypeId(3 + record_id as u32),
                    },
                    position,
                )?;
            }
            Instruction::ArrayLen(_) => {
                let value = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified array stack underflow"))?;
                let (handle, type_id) = match value {
                    Value::Obj { handle, type_id } => (handle, type_id),
                    _ => return Err(err(position, "array length requires array")),
                };
                if !matches!(
                    program.types.get(type_id.0 as usize),
                    Some(crate::semantic::TypeDesc::Array(_))
                ) {
                    return Err(err(position, "array length type mismatch"));
                }
                let len = arena
                    .get(handle)
                    .ok_or_else(|| err(position, "invalid object handle"))?
                    .len();
                let len = i64::try_from(len)
                    .map_err(|_| resource_err(position, "array length exceeds Int range"))?;
                if track_refs {
                    release_value(value, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Int(len),
                    position,
                )?;
            }
            Instruction::ArrayGet(_) => {
                let index = pop_int(&mut stack, position)?;
                let array = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified array stack underflow"))?;
                let (handle, type_id) = match array {
                    Value::Obj { handle, type_id } => (handle, type_id),
                    _ => return Err(err(position, "array index requires array")),
                };
                if !matches!(
                    program.types.get(type_id.0 as usize),
                    Some(crate::semantic::TypeDesc::Array(_))
                ) {
                    return Err(err(position, "array index type mismatch"));
                }
                let values = arena
                    .get(handle)
                    .ok_or_else(|| err(position, "invalid object handle"))?;
                let index = usize::try_from(index)
                    .map_err(|_| err(position, "array index out of bounds"))?;
                let value = *values
                    .get(index)
                    .ok_or_else(|| err(position, "array index out of bounds"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let value = clone_value_owned(value, &mut arena, &mut strings, &mut rc, position)?;
                if track_refs {
                    release_value(array, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::RecordGet(record_id, field, _) => {
                let record = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified record stack underflow"))?;
                let (handle, type_id) = match record {
                    Value::Obj { handle, type_id } => (handle, type_id),
                    _ => return Err(err(position, "record field access requires record")),
                };
                if type_id.0 != 3 + record_id as u32 {
                    return Err(err(position, "record field type mismatch"));
                }
                if program
                    .records
                    .get(record_id)
                    .is_none_or(|layout| field >= layout.fields.len())
                {
                    return Err(err(position, "record field index out of bounds"));
                }
                let value = *arena
                    .get(handle)
                    .and_then(|fields| fields.get(field))
                    .ok_or_else(|| err(position, "invalid record object layout"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let value = clone_value_owned(value, &mut arena, &mut strings, &mut rc, position)?;
                if track_refs {
                    release_value(
                        record,
                        &mut arena,
                        &mut strings,
                        &mut rc,
                        &mut own,
                        position,
                    )?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::NativeLength(_) => {
                let input = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified native length stack underflow"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let value = native_length(input, program, &arena, &strings, position)?;
                if track_refs {
                    release_value(input, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::NativeSlice(type_id, _) => {
                let end = pop_int(&mut stack, position)?;
                let start = pop_int(&mut stack, position)?;
                let input = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified native slice stack underflow"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let value = native_slice(
                    input,
                    (start, end),
                    type_id,
                    program,
                    &mut arena,
                    &mut strings,
                    position,
                )?;
                if track_refs {
                    retain_value(value, &arena, &mut rc, position)?;
                    release_value(input, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::NativeJoin(_) => {
                let separator = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified native join stack underflow"))?;
                let values = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified native join stack underflow"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let value =
                    native_join(values, separator, program, &arena, &mut strings, position)?;
                if track_refs {
                    release_value(
                        values,
                        &mut arena,
                        &mut strings,
                        &mut rc,
                        &mut own,
                        position,
                    )?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::NativeSplit(type_id, _) => {
                let separator = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified native split stack underflow"))?;
                let value = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified native split stack underflow"))?;
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let input = value;
                let value = native_split(
                    input,
                    separator,
                    type_id,
                    program,
                    &mut arena,
                    &mut strings,
                    position,
                )?;
                if track_refs {
                    release_value(input, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
            }
            Instruction::Mutate(..) | Instruction::MutatePath(..) => {
                let (slot, index_count, path) = decode_mutation_path(ins, program, position)?;
                let replacement = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified mutation value underflow"))?;
                let mut indices = Vec::new();
                indices.try_reserve(index_count).map_err(|e| {
                    resource_err(position, &format!("mutation index allocation failed: {e}"))
                })?;
                for _ in 0..index_count {
                    let index = pop_int(&mut stack, position)?;
                    indices.push(
                        usize::try_from(index)
                            .map_err(|_| err(position, "array index out of bounds"))?,
                    );
                }
                indices.reverse();
                let root_index = base
                    .checked_add(slot)
                    .ok_or_else(|| err(position, "local index out of bounds"))?;
                let root = *locals
                    .get(root_index)
                    .ok_or_else(|| err(position, "local index out of bounds"))?;
                let new_root = apply_mutation(
                    root,
                    &path,
                    &indices,
                    replacement,
                    MutationContext {
                        layout: TypeLayout {
                            types: &program.types,
                            records: &program.records,
                        },
                        arena: &mut arena,
                        strings: &mut strings,
                        position,
                    },
                )?;
                let owner = *local_owners
                    .get(root_index)
                    .ok_or_else(|| err(position, "local index out of bounds"))?;
                transfer_value(new_root, owner, &mut arena, &mut strings, position)?;
                if track_refs {
                    retain_value(new_root, &arena, &mut rc, position)?;
                    release_value(root, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                    release_value(
                        replacement,
                        &mut arena,
                        &mut strings,
                        &mut rc,
                        &mut own,
                        position,
                    )?;
                }
                locals[root_index] = new_root;
            }
            Instruction::Dup => {
                let value = *stack
                    .last()
                    .ok_or_else(|| err(position, "verified operand stack underflow"))?;
                let duplicated = if track_refs {
                    match value {
                        Value::Obj { .. } => {
                            clone_value_owned(value, &mut arena, &mut strings, &mut rc, position)?
                        }
                        Value::Ref(_) | Value::WeakRef(_) => {
                            retain_value(value, &arena, &mut rc, position)?;
                            value
                        }
                        Value::Str(index) => Value::Str(strings.clone_string(index, position)?),
                        Value::Int(_) | Value::Bool(_) | Value::Func(_) => value,
                        Value::Own(_) => {
                            return Err(err(position, "own values cannot be duplicated"));
                        }
                    }
                } else {
                    value
                };
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    duplicated,
                    position,
                )?;
            }
            Instruction::ResultNew(type_id, is_err, _) => {
                if !matches!(
                    program.types.get(type_id),
                    Some(crate::semantic::TypeDesc::Result { .. })
                ) {
                    return Err(err(position, "invalid Result type metadata"));
                }
                let payload = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified Result stack underflow"))?;
                if matches!(payload, Value::Own(_)) {
                    return Err(err(position, "own values cannot be embedded in a Result"));
                }
                check_value_slot(stack.len(), locals.len(), value_slot_limit, position)?;
                let mut stage = arena
                    .preflight(&[2])
                    .map_err(|error| arena_err(position, error))?;
                Arena::stage_object(&mut stage, vec![Value::Int(i64::from(is_err)), payload])
                    .map_err(|error| arena_err(position, error))?;
                let handle = arena
                    .commit(stage)
                    .map_err(|error| arena_err(position, error))?[0];
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Obj {
                        handle,
                        type_id: crate::semantic::TypeId(type_id as u32),
                    },
                    position,
                )?;
            }
            Instruction::FunctionRef(..)
            | Instruction::MakeClosure(..)
            | Instruction::CallIndirect(..) => {
                closure::dispatch(
                    ins,
                    &mut closure::ExecuteContext {
                        stack: &mut stack,
                        locals: &mut locals,
                        frames: &mut frames,
                        base: &mut base,
                        ip: &mut ip,
                        arena: &mut arena,
                        rc: &mut rc,
                        own: &mut own,
                        strings: &mut strings,
                        program,
                        position,
                        value_slot_limit,
                        track_refs,
                        slot_budget: &mut slot_budget,
                        warning,
                        local_owners: &mut local_owners,
                    },
                )?;
            }
            Instruction::OwnNew(..)
            | Instruction::OwnMove(..)
            | Instruction::OwnClone(..)
            | Instruction::OwnIndex(..)
            | Instruction::OwnField(..) => {
                own::handle(
                    ins,
                    own::Context {
                        stack: &mut stack,
                        locals: &mut locals,
                        base,
                        arena: &mut arena,
                        rc: &mut rc,
                        own: &mut own,
                        strings: &mut strings,
                        program,
                        position,
                        value_slot_limit,
                        track_refs,
                    },
                )?;
            }
            Instruction::ResultIsOk(..)
            | Instruction::ResultPayload(..)
            | Instruction::RefNew(..)
            | Instruction::RefGet(..)
            | Instruction::RefSet(..)
            | Instruction::WeakDowngrade(..)
            | Instruction::WeakUpgrade(..)
            | Instruction::OptionIsSome(..)
            | Instruction::OptionPayload(..)
            | Instruction::Pop(..)
            | Instruction::DropSlot(..) => {
                references::handle(
                    ins,
                    references::Context {
                        stack: &mut stack,
                        locals: &mut locals,
                        base,
                        arena: &mut arena,
                        rc: &mut rc,
                        own: &mut own,
                        strings: &mut strings,
                        program,
                        position,
                        value_slot_limit,
                        track_refs,
                    },
                )?;
            }
            Instruction::DeepEq(_) => {
                let rhs = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified equality stack underflow"))?;
                let lhs = stack
                    .pop()
                    .ok_or_else(|| err(position, "verified equality stack underflow"))?;
                let equal = values_equal(lhs, rhs, &strings, &arena, program, position)?;
                if track_refs {
                    release_value(lhs, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                    release_value(rhs, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Bool(equal),
                    position,
                )?;
            }
            Instruction::Store(i) => {
                let value = stack.pop().unwrap();
                let index = base + i;
                let owner = *local_owners
                    .get(index)
                    .ok_or_else(|| err(position, "local index out of bounds"))?;
                transfer_value(value, owner, &mut arena, &mut strings, position)?;
                if track_refs {
                    release_value(
                        locals[index],
                        &mut arena,
                        &mut strings,
                        &mut rc,
                        &mut own,
                        position,
                    )?;
                }
                locals[index] = value;
                local_owners[index] = owner;
            }
            Instruction::Print(_) => {
                let v = stack.pop().unwrap();
                match v {
                    Value::Int(n) => writeln!(output, "{n}")
                        .map_err(|e| host_io_err(position, &format!("output error: {e}")))?,
                    Value::Bool(b) => writeln!(output, "{b}")
                        .map_err(|e| host_io_err(position, &format!("output error: {e}")))?,
                    Value::Str(i) => {
                        strings
                            .with_string(i, |text| {
                                writeln!(output, "{text}").map_err(|e| {
                                    host_io_err(position, &format!("output error: {e}"))
                                })
                            })
                            .ok_or_else(|| err(position, "string index out of bounds"))??;
                    }
                    Value::Obj { handle, type_id } => {
                        write_object(output, handle, type_id, &arena, program, &strings, position)?;
                        writeln!(output)
                            .map_err(|e| host_io_err(position, &format!("output error: {e}")))?;
                    }
                    Value::Ref(bits) => {
                        let id = RcId::from_bits(bits);
                        writeln!(output, "Ref#{}:{}", id.slot(), id.generation())
                            .map_err(|e| host_io_err(position, &format!("output error: {e}")))?;
                    }
                    Value::WeakRef(bits) => {
                        let id = RcId::from_bits(bits);
                        writeln!(output, "WeakRef#{}:{}", id.slot(), id.generation())
                            .map_err(|e| host_io_err(position, &format!("output error: {e}")))?;
                    }
                    Value::Func(template) => writeln!(output, "Fn#{template}")
                        .map_err(|e| host_io_err(position, &format!("output error: {e}")))?,
                    Value::Own(_) => return Err(err(position, "own value cannot be printed")),
                }
                if track_refs {
                    release_value(v, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
            }
            Instruction::Jump(to) => ip = to,
            Instruction::JumpIfFalseKeep(to, _) => match stack.last() {
                Some(Value::Bool(false)) => ip = to,
                Some(Value::Bool(true)) => {
                    stack.pop();
                }
                _ => {
                    return Err(err(position, "logical operand must be boolean"));
                }
            },
            Instruction::JumpIfTrueKeep(to, _) => match stack.last() {
                Some(Value::Bool(true)) => ip = to,
                Some(Value::Bool(false)) => {
                    stack.pop();
                }
                _ => {
                    return Err(err(position, "logical operand must be boolean"));
                }
            },
            Instruction::JumpIfFalse(to, _) => match stack.pop().unwrap() {
                Value::Bool(false) => ip = to,
                Value::Bool(true) => {}
                _ => return Err(err(position, "branch condition must be boolean")),
            },
            Instruction::Not(_) => match stack.pop().unwrap() {
                Value::Bool(b) => push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Bool(!b),
                    position,
                )?,
                _ => return Err(err(position, "logical not requires a boolean")),
            },
            Instruction::AssertBool(_) => {
                if !matches!(stack.last(), Some(Value::Bool(_))) {
                    return Err(err(position, "logical operands must be boolean"));
                }
            }
            Instruction::Neg(_) => {
                let a = pop_int(&mut stack, position)?;
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Int(
                        a.checked_neg()
                            .ok_or_else(|| err(position, "integer overflow"))?,
                    ),
                    position,
                )?;
            }
            op => {
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                let result = match op {
                    Instruction::Eq(_) => {
                        Value::Bool(values_equal(a, b, &strings, &arena, program, position)?)
                    }
                    Instruction::Ne(_) => {
                        Value::Bool(!values_equal(a, b, &strings, &arena, program, position)?)
                    }
                    Instruction::Add(_) if matches!((&a, &b), (Value::Str(_), Value::Str(_))) => {
                        return Err(err(position, "string concatenation is not supported yet"));
                    }
                    Instruction::Add(_) => add_values(a, b, position)?,
                    Instruction::Sub(_) => {
                        Value::Int(int_bin(a, b, position, |x, y| x.checked_sub(y))?)
                    }
                    Instruction::Mul(_) => {
                        Value::Int(int_bin(a, b, position, |x, y| x.checked_mul(y))?)
                    }
                    Instruction::Div(_) => {
                        let (x, y) = int_pair(a, b, position)?;
                        if y == 0 {
                            return Err(err(position, "division by zero"));
                        }
                        Value::Int(
                            x.checked_div(y)
                                .ok_or_else(|| err(position, "integer overflow"))?,
                        )
                    }
                    Instruction::Mod(_) => {
                        let (x, y) = int_pair(a, b, position)?;
                        if y == 0 {
                            return Err(err(position, "division by zero"));
                        }
                        Value::Int(
                            x.checked_rem(y)
                                .ok_or_else(|| err(position, "integer overflow"))?,
                        )
                    }
                    Instruction::Lt(_)
                    | Instruction::Le(_)
                    | Instruction::Gt(_)
                    | Instruction::Ge(_) => {
                        let (x, y) = int_pair(a, b, position)?;
                        Value::Bool(match op {
                            Instruction::Lt(_) => x < y,
                            Instruction::Le(_) => x <= y,
                            Instruction::Gt(_) => x > y,
                            _ => x >= y,
                        })
                    }
                    _ => unreachable!(),
                };
                if track_refs && matches!(op, Instruction::Eq(_) | Instruction::Ne(_)) {
                    release_value(a, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                    release_value(b, &mut arena, &mut strings, &mut rc, &mut own, position)?;
                }
                push_value(&mut stack, locals.len(), value_slot_limit, result, position)?;
            }
        }
        if let Some(slot_budget) = &mut slot_budget {
            slot_budget.check_operands(stack.len(), position, warning)?;
        }
    }
}
