mod aggregate;
mod cleanup;
mod execute;
mod instruction;
mod native;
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
    run_with_value_slot_limit(program, output, instruction_limit, DEFAULT_VALUE_SLOT_LIMIT)
}

pub fn run_with_value_slot_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
) -> Result<(), Error> {
    run_with_rc_limit(
        program,
        output,
        instruction_limit,
        value_slot_limit,
        DEFAULT_ARENA_BYTE_LIMIT,
        DEFAULT_RC_BYTE_LIMIT,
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
            value_slot_limit,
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
    let value_slot_limit = usize::try_from(budget.stack.hard).map_err(|_| {
        Error::at(
            crate::ErrorKind::Resource,
            crate::Position { line: 1, column: 1 },
            "stack budget exceeds host usize",
        )
    })?;
    run_impl(
        program,
        output,
        &ExecutionConfig {
            value_slot_limit,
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
        Instruction::NativeLength(_) => TypedOp::NativeLength,
        Instruction::NativeSlice(type_id, _) => TypedOp::NativeSlice { type_id },
        Instruction::NativeJoin(_) => TypedOp::NativeJoin,
        Instruction::NativeSplit(type_id, _) => TypedOp::NativeSplit { type_id },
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

pub(crate) fn verify_op<P>(instruction: &Instruction<P>) -> crate::bytecode_verify::Op {
    use crate::bytecode_verify::Op;
    match *instruction {
        Instruction::Int(_) | Instruction::Bool(_) | Instruction::Str(_) => match *instruction {
            Instruction::Str(index) => Op::Constant(index),
            _ => Op::Plain { pops: 0, pushes: 1 },
        },
        Instruction::Load(index) => Op::Local(index),
        Instruction::Store(index) => Op::Store(index),
        Instruction::AddLocalsTo(dst, a, b, _) => Op::FusedLocals { dst, a, b },
        Instruction::AddLocalImmediateTo(dst, src, _, _) => Op::FusedImmediate { dst, src },
        Instruction::Jump(target) => Op::Jump(target),
        Instruction::JumpIfFalse(target, _) => Op::BranchBool(target),
        Instruction::JumpIfFalseKeep(target, _) | Instruction::JumpIfTrueKeep(target, _) => {
            Op::BranchKeep(target)
        }
        Instruction::Call(function, argc, _) => Op::Call { function, argc },
        Instruction::ArrayNew(_, count, _) => Op::Plain {
            pops: count,
            pushes: 1,
        },
        Instruction::RecordNew(_, count, _) => Op::Plain {
            pops: count,
            pushes: 1,
        },
        Instruction::ArrayLen(_) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::ArrayGet(_) => Op::Plain { pops: 2, pushes: 1 },
        Instruction::RecordGet(_, _, _) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::DeepEq(_) => Op::Plain { pops: 2, pushes: 1 },
        Instruction::NativeLength(_) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::NativeSlice(_, _) => Op::Plain { pops: 3, pushes: 1 },
        Instruction::NativeJoin(_) => Op::Plain { pops: 2, pushes: 1 },
        Instruction::NativeSplit(_, _) => Op::Plain { pops: 2, pushes: 1 },
        Instruction::Mutate(slot, indices, _, _, _)
        | Instruction::MutatePath(slot, indices, _, _, _) => Op::Mutate { slot, indices },
        Instruction::Dup => Op::Plain { pops: 0, pushes: 1 },
        Instruction::ResultNew(..)
        | Instruction::ResultIsOk(..)
        | Instruction::ResultPayload(..)
        | Instruction::RefNew(..)
        | Instruction::RefGet(..)
        | Instruction::WeakDowngrade(..)
        | Instruction::WeakUpgrade(..)
        | Instruction::OptionIsSome(..)
        | Instruction::OptionPayload(..) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::RefSet(..) => Op::Plain { pops: 2, pushes: 1 },
        Instruction::Pop(_) => Op::Plain { pops: 1, pushes: 0 },
        Instruction::DropSlot(_, _) => Op::Plain { pops: 0, pushes: 0 },
        Instruction::OwnNew(..) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::OwnMove(..) | Instruction::OwnClone(..) | Instruction::OwnField(..) => {
            Op::Plain { pops: 0, pushes: 1 }
        }
        Instruction::OwnIndex(..) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::FunctionRef(..) => Op::Plain { pops: 0, pushes: 1 },
        Instruction::MakeClosure(_, count, _, _) => Op::Plain {
            pops: count,
            pushes: 1,
        },
        Instruction::CallIndirect(_, argc, _) => Op::Plain {
            pops: argc + 1,
            pushes: 1,
        },
        Instruction::EnterScope(..)
        | Instruction::ExitScope(..)
        | Instruction::UnwindScopes(..) => Op::Plain { pops: 0, pushes: 0 },
        Instruction::Return => Op::Return,
        Instruction::Halt => Op::Halt,
        Instruction::Neg(_) | Instruction::Not(_) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::AssertBool(_) => Op::Peek,
        Instruction::Print(_) => Op::Plain { pops: 1, pushes: 0 },
        Instruction::Add(_)
        | Instruction::Sub(_)
        | Instruction::Mul(_)
        | Instruction::Div(_)
        | Instruction::Mod(_)
        | Instruction::Eq(_)
        | Instruction::Ne(_)
        | Instruction::Lt(_)
        | Instruction::Le(_)
        | Instruction::Gt(_)
        | Instruction::Ge(_) => Op::Plain { pops: 2, pushes: 1 },
    }
}
