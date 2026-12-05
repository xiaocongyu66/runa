mod aggregate;
mod cleanup;
mod execute;
mod instruction;
pub(crate) mod native;
mod own;
mod rc;
mod value;

#[cfg(test)]
mod tests;

use crate::budget::{Budget, BudgetPool, BudgetWarning, RunReport};
use crate::{Error, Program};
use execute::{ExecutionConfig, run_impl};
use std::io::Write;

pub(crate) use instruction::{Instruction, attach_position, split_instruction};
pub(super) use own::{DEFAULT_OWN_BYTE_LIMIT, OwnId};
pub(super) use rc::{DEFAULT_RC_BYTE_LIMIT, RcHeap, RcId};

#[derive(Clone, Copy, Debug)]
pub(crate) enum MutationStep {
    Field(usize),
    Index,
}

pub(crate) const DEFAULT_VALUE_SLOT_LIMIT: usize = 1_000_000;
pub(crate) const DEFAULT_ARENA_BYTE_LIMIT: u64 = 64 * 1024 * 1024;

pub fn run<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
) -> Result<(), Error> {
    run_with_limits(
        program,
        output,
        instruction_limit,
        DEFAULT_VALUE_SLOT_LIMIT,
        DEFAULT_ARENA_BYTE_LIMIT,
    )
}

pub fn run_with_limits<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
    arena_byte_limit: u64,
) -> Result<(), Error> {
    run_with_rc_limit(
        program,
        output,
        instruction_limit,
        value_slot_limit,
        arena_byte_limit,
        DEFAULT_RC_BYTE_LIMIT,
    )
}

pub fn run_with_rc_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
    arena_byte_limit: u64,
    rc_byte_limit: u64,
) -> Result<(), Error> {
    run_with_own_limit(
        program,
        output,
        instruction_limit,
        value_slot_limit,
        arena_byte_limit,
        rc_byte_limit,
        DEFAULT_OWN_BYTE_LIMIT,
    )
}

pub fn run_with_own_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
    arena_byte_limit: u64,
    rc_byte_limit: u64,
    own_byte_limit: u64,
) -> Result<(), Error> {
    let memory_limit = arena_byte_limit.max(rc_byte_limit).max(own_byte_limit);
    let budget = Budget {
        instructions: BudgetPool {
            soft: instruction_limit,
            hard: instruction_limit,
        },
        memory: BudgetPool {
            soft: memory_limit,
            hard: memory_limit,
        },
        stack: BudgetPool {
            soft: value_slot_limit as u64,
            hard: value_slot_limit as u64,
        },
        time: None,
        instruction_batch: 1,
    };
    run_impl(
        program,
        output,
        &ExecutionConfig {
            arena_byte_limit,
            rc_byte_limit,
            own_byte_limit,
            budget,
            legacy: true,
        },
        &mut |_| true,
    )
    .map(|_| ())
}

pub fn run_with_budget<W: Write>(
    program: &Program,
    output: &mut W,
    budget: &Budget,
    warning: &mut dyn FnMut(BudgetWarning) -> bool,
) -> Result<RunReport, Error> {
    run_impl(
        program,
        output,
        &ExecutionConfig {
            arena_byte_limit: budget.memory.hard,
            rc_byte_limit: budget.memory.hard,
            own_byte_limit: budget.memory.hard,
            budget: *budget,
            legacy: false,
        },
        warning,
    )
}

pub(crate) fn typed_verify_op<P>(instruction: &Instruction<P>) -> crate::typed_verify::TypedOp {
    use crate::typed_verify::TypedOp;
    match *instruction {
        Instruction::Int(_) => TypedOp::Int,
        Instruction::Bool(_) => TypedOp::Bool,
        Instruction::Str(index) => TypedOp::Str(index),
        Instruction::Load(slot) => TypedOp::Load(slot),
        Instruction::Store(slot) => TypedOp::Store(slot),
        Instruction::Neg(_) => TypedOp::Neg,
        Instruction::Not(_) => TypedOp::Not,
        Instruction::AssertBool(_) => TypedOp::AssertBool,
        Instruction::Add(_) => TypedOp::Add,
        Instruction::AddLocalsTo(dst, a, b, _) => TypedOp::FusedAddLocals { dst, a, b },
        Instruction::AddLocalImmediateTo(dst, src, _, _) => TypedOp::FusedAddImmediate { dst, src },
        Instruction::Sub(_) => TypedOp::Sub,
        Instruction::Mul(_) => TypedOp::Mul,
        Instruction::Div(_) => TypedOp::Div,
        Instruction::Mod(_) => TypedOp::Mod,
        Instruction::Eq(_) => TypedOp::Eq,
        Instruction::Ne(_) => TypedOp::Ne,
        Instruction::Lt(_) => TypedOp::Lt,
        Instruction::Le(_) => TypedOp::Le,
        Instruction::Gt(_) => TypedOp::Gt,
        Instruction::Ge(_) => TypedOp::Ge,
        Instruction::Print(_) => TypedOp::Print,
        Instruction::Jump(target) => TypedOp::Jump(target),
        Instruction::JumpIfFalse(target, _) => TypedOp::BranchBool(target),
        Instruction::JumpIfFalseKeep(target, _) | Instruction::JumpIfTrueKeep(target, _) => {
            TypedOp::BranchKeep(target)
        }
        Instruction::Call(function, argc, _) => TypedOp::Call { function, argc },
        Instruction::ArrayNew(type_id, count, _) => TypedOp::ArrayNew { type_id, count },
        Instruction::RecordNew(record_id, count, _) => TypedOp::RecordNew { record_id, count },
        Instruction::ArrayLen(_) => TypedOp::ArrayLen,
        Instruction::ArrayGet(_) => TypedOp::ArrayGet,
        Instruction::RecordGet(record_id, field, _) => TypedOp::RecordGet { record_id, field },
        Instruction::DeepEq(_) => TypedOp::DeepEq,
        Instruction::NativeCall(native_id, argc, type_id, _) => TypedOp::NativeCall {
            native_id,
            argc,
            type_id,
        },
        Instruction::Mutate(slot, indices, path, path_len, _) => TypedOp::Mutate {
            slot,
            indices,
            path_len,
            path,
        },
        Instruction::MutatePath(slot, indices, path_id, path_len, _) => TypedOp::MutatePath {
            slot,
            indices,
            path_id,
            path_len,
        },
        Instruction::Dup => TypedOp::Dup,
        Instruction::ResultNew(type_id, is_err, _) => TypedOp::ResultNew { type_id, is_err },
        Instruction::ResultIsOk(_) => TypedOp::ResultIsOk,
        Instruction::ResultPayload(type_id, is_err, _) => {
            TypedOp::ResultPayload { type_id, is_err }
        }
        Instruction::RefNew(result_type, _) => TypedOp::RefNew { result_type },
        Instruction::RefGet(result_type, _) => TypedOp::RefGet { result_type },
        Instruction::RefSet(result_type, _) => TypedOp::RefSet { result_type },
        Instruction::WeakDowngrade(result_type, _) => TypedOp::WeakDowngrade { result_type },
        Instruction::WeakUpgrade(result_type, _) => TypedOp::WeakUpgrade { result_type },
        Instruction::OptionIsSome(_) => TypedOp::OptionIsSome,
        Instruction::OptionPayload(option_type, _) => TypedOp::OptionPayload { option_type },
        Instruction::Pop(_) => TypedOp::Pop,
        Instruction::DropSlot(slot, _) => TypedOp::DropSlot(slot),
        Instruction::OwnNew(type_id, _) => TypedOp::OwnNew { type_id },
        Instruction::OwnMove(slot, _) => TypedOp::OwnMove(slot),
        Instruction::OwnClone(slot, _) => TypedOp::OwnClone(slot),
        Instruction::OwnIndex(slot, _) => TypedOp::OwnIndex(slot),
        Instruction::OwnField(slot, field, _) => TypedOp::OwnField { slot, field },
        Instruction::FunctionRef(template, _) => TypedOp::FunctionRef { template },
        Instruction::MakeClosure(template, count, own, _) => TypedOp::MakeClosure {
            template,
            count,
            own,
        },
        Instruction::CallIndirect(type_id, argc, _) => TypedOp::CallIndirect { type_id, argc },
        Instruction::EnterScope(scope_id, local_base, local_slots, _) => TypedOp::EnterScope {
            scope_id,
            local_base,
            local_slots,
        },
        Instruction::ExitScope(scope_id, _) => TypedOp::ExitScope { scope_id },
        Instruction::UnwindScopes(target_depth, _) => TypedOp::UnwindScopes { target_depth },
        Instruction::Return => TypedOp::Return,
        Instruction::Halt => TypedOp::Halt,
    }
}
