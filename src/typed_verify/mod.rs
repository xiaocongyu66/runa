//! Typed verification for V2 bytecode.
//!
//! Unlike the V1 stack-depth verifier, this module tracks operand-stack types
//! and local initialization state (`Uninit | Init(TypeId)`). It rejects type
//! mismatches, use of uninitialized locals, and inconsistent control-flow
//! merges before execution. Aggregate opcodes are added in a later slice; this
//! skeleton covers scalar instructions and the state machinery.

use crate::bytecode::validate_type_graph;
use crate::semantic::{TypeDesc, TypeId};
use crate::{Error, FunctionInfo, FunctionTypeInfo};
use std::collections::VecDeque;

mod functions;
mod ops;
mod references;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod v5_tests;
#[cfg(test)]
mod v6_tests;
#[cfg(test)]
mod v8_tests;

pub(crate) use ops::TypedOp;
pub(crate) use state::{LocalState, RegionBudgetSummary};

use ops::step;
use state::{FrameState, Region, StepContext, invalid, merge_state};

pub(crate) struct VerifyInput<'a> {
    pub version: u16,
    pub ops: &'a [TypedOp],
    pub types: &'a [TypeDesc],
    pub constant_count: usize,
    pub local_count: usize,
    pub root_locals: &'a [usize],
    pub local_types: &'a [TypeId],
    pub local_owns: &'a [bool],
    pub functions: &'a [FunctionInfo],
    pub signatures: &'a [FunctionTypeInfo],
    pub records: &'a [crate::semantic::RecordLayout],
    pub mutation_paths: &'a [Vec<u32>],
}

#[cfg(test)]
pub(crate) fn verify(input: VerifyInput<'_>) -> Result<(), Error> {
    verify_with_summary(input).map(|_| ())
}

pub(crate) fn verify_with_summary(
    input: VerifyInput<'_>,
) -> Result<Vec<RegionBudgetSummary>, Error> {
    let VerifyInput {
        version,
        ops,
        types,
        constant_count,
        local_count,
        root_locals,
        local_types,
        local_owns,
        functions,
        signatures,
        records,
        mutation_paths,
    } = input;
    if ops.is_empty() {
        return Err(invalid("bytecode is empty"));
    }
    if matches!(
        version,
        crate::bytecode::V5 | crate::bytecode::V6 | crate::bytecode::V7 | crate::bytecode::V8
    ) {
        validate_type_graph(types, records)?;
    }
    functions::validate_function_metadata(version, types, signatures)?;
    if signatures.len() != functions.len() {
        return Err(invalid("function signature count mismatch"));
    }
    if !root_locals.is_empty() && root_locals.len() != functions.len() + 1 {
        return Err(invalid("root local metadata count mismatch"));
    }
    for (function, signature) in functions.iter().zip(signatures) {
        if function.params != signature.params.len()
            || function.locals != signature.locals.len()
            || signature.locals.get(..signature.params.len()) != Some(signature.params.as_slice())
            || signature
                .params
                .iter()
                .chain(std::iter::once(&signature.result))
                .chain(&signature.locals)
                .any(|ty| ty.0 as usize >= types.len())
        {
            return Err(invalid("invalid function type metadata"));
        }
    }
    if !matches!(
        version,
        crate::bytecode::V6 | crate::bytecode::V7 | crate::bytecode::V8
    ) && local_owns.iter().any(|own| *own)
    {
        return Err(invalid("ownership metadata requires V6"));
    }
    if local_count > 1_000_000
        || local_types.len() != local_count
        || local_owns.len() != local_count
        || local_types.iter().any(|ty| ty.0 as usize >= types.len())
        || types.len() < 3
        || types.first() != Some(&TypeDesc::Int)
        || types.get(1) != Some(&TypeDesc::Bool)
        || types.get(2) != Some(&TypeDesc::String)
        || records.iter().enumerate().any(|(index, _)| {
            !types.contains(&TypeDesc::Record(crate::semantic::RecordId(index as u32)))
        })
    {
        return Err(invalid("invalid typed verifier metadata"));
    }
    let main_end = functions.first().map(|f| f.entry).unwrap_or(ops.len());
    if main_end == 0 || main_end > ops.len() {
        return Err(invalid("invalid main program region"));
    }
    let mut regions = Vec::with_capacity(functions.len() + 1);
    regions.push(Region {
        start: 0,
        end: main_end,
        locals: local_count,
        root_locals: root_locals.first().copied().unwrap_or(local_count),
        local_types: local_types.to_vec(),
        local_owns: local_owns.to_vec(),
    });
    let mut prior_end = main_end;
    for (index, function) in functions.iter().enumerate() {
        if function.id != index
            || function.entry != prior_end
            || function.entry >= function.end
            || function.end > ops.len()
            || function.params > function.locals
            || signatures[index].param_owns.len() != function.params
            || signatures[index].local_owns.len() != function.locals
            || (!matches!(
                version,
                crate::bytecode::V6 | crate::bytecode::V7 | crate::bytecode::V8
            ) && (signatures[index].result_own
                || signatures[index].param_owns.iter().any(|own| *own)
                || signatures[index].local_owns.iter().any(|own| *own)))
        {
            return Err(invalid("invalid function metadata"));
        }
        prior_end = function.end;
        regions.push(Region {
            start: function.entry,
            end: function.end,
            locals: function.locals,
            root_locals: root_locals
                .get(index + 1)
                .copied()
                .unwrap_or(function.locals),
            local_types: signatures[index].locals.clone(),
            local_owns: signatures[index].local_owns.clone(),
        });
    }
    if prior_end != ops.len() {
        return Err(invalid("bytecode after final function region"));
    }
    for (region_index, region) in regions.iter().enumerate() {
        for op in ops.iter().take(region.end).skip(region.start) {
            if !matches!(version, crate::bytecode::V7 | crate::bytecode::V8)
                && matches!(
                    op,
                    TypedOp::FunctionRef { .. }
                        | TypedOp::MakeClosure { .. }
                        | TypedOp::CallIndirect { .. }
                )
            {
                return Err(invalid("function operations require V7"));
            }
            if !matches!(
                version,
                crate::bytecode::V6 | crate::bytecode::V7 | crate::bytecode::V8
            ) && matches!(
                op,
                TypedOp::OwnNew { .. }
                    | TypedOp::OwnMove(_)
                    | TypedOp::OwnClone(_)
                    | TypedOp::OwnIndex(_)
                    | TypedOp::OwnField { .. }
            ) {
                return Err(invalid("ownership operations require V6"));
            }
            match *op {
                TypedOp::Str(index) if index >= constant_count => {
                    return Err(invalid("constant index out of bounds"));
                }
                TypedOp::Load(slot)
                | TypedOp::Store(slot)
                | TypedOp::DropSlot(slot)
                | TypedOp::OwnMove(slot)
                | TypedOp::OwnClone(slot)
                | TypedOp::OwnIndex(slot)
                    if slot >= region.locals =>
                {
                    return Err(invalid("local index out of bounds"));
                }
                TypedOp::FusedAddLocals { dst, a, b }
                    if [dst, a, b].iter().any(|slot| *slot >= region.locals) =>
                {
                    return Err(invalid("local index out of bounds"));
                }
                TypedOp::FusedAddImmediate { dst, src }
                    if dst >= region.locals || src >= region.locals =>
                {
                    return Err(invalid("local index out of bounds"));
                }
                TypedOp::ArrayNew { type_id, .. }
                    if !matches!(types.get(type_id), Some(TypeDesc::Array(_))) =>
                {
                    return Err(invalid("invalid array constructor type"));
                }
                TypedOp::RecordNew { record_id, count }
                    if records
                        .get(record_id)
                        .is_none_or(|layout| layout.fields.len() != count) =>
                {
                    return Err(invalid("invalid record constructor layout"));
                }
                TypedOp::OwnField { slot, .. } if slot >= region.locals => {
                    return Err(invalid("local index out of bounds"));
                }
                TypedOp::RecordGet { record_id, field }
                    if records
                        .get(record_id)
                        .is_none_or(|layout| field >= layout.fields.len()) =>
                {
                    return Err(invalid("record field index out of bounds"));
                }
                TypedOp::Jump(target) | TypedOp::BranchBool(target)
                    if target < region.start || target >= region.end =>
                {
                    return Err(invalid("jump crosses function boundary"));
                }
                TypedOp::BranchKeep(target) if target < region.start || target >= region.end => {
                    return Err(invalid("jump crosses function boundary"));
                }
                TypedOp::Halt if region_index != 0 => {
                    return Err(invalid("halt inside function region"));
                }
                _ => {}
            }
        }
    }
    let mut states: Vec<Vec<Option<FrameState>>> = regions
        .iter()
        .map(|region| vec![None; region.end - region.start])
        .collect();
    let mut queue = VecDeque::new();
    for (index, region) in regions.iter().enumerate() {
        let mut locals = vec![LocalState::Uninit; region.locals];
        if index > 0 {
            let sig = &signatures[index - 1];
            for (slot, ty) in sig.params.iter().enumerate() {
                locals[slot] = LocalState::Init(*ty);
            }
            for capture in &sig.captures {
                locals[capture.slot] = LocalState::Init(capture.ty);
            }
        }
        let state = FrameState {
            stack: Vec::new(),
            locals,
            scopes: Vec::new(),
            active_locals: region.root_locals,
        };
        merge_state(&mut states[index][0], state)?;
        queue.push_back((region.start, index));
    }
    while let Some((ip, region_index)) = queue.pop_front() {
        let region = &regions[region_index];
        let mut state = states[region_index][ip - region.start]
            .clone()
            .ok_or_else(|| invalid("missing verifier state"))?;
        let successors = step(
            ip,
            ops[ip],
            &mut state,
            &StepContext {
                version,
                constant_count,
                functions,
                signatures,
                types,
                records,
                mutation_paths,
            },
            region,
        )?;
        for (succ, successor_frame) in successors {
            if succ >= region.end {
                return Err(invalid("control flow falls past region end"));
            }
            let successor_state = &mut states[region_index][succ - region.start];
            let was_unseen = successor_state.is_none();
            let before = successor_state.clone();
            merge_state(successor_state, successor_frame)?;
            if was_unseen || before != *successor_state {
                queue.push_back((succ, region_index));
            }
        }
    }
    if states.iter().zip(&regions).any(|(region_states, region)| {
        region_states.iter().any(Option::is_none) || region.end <= region.start
    }) {
        return Err(invalid("unreachable bytecode is not allowed in V2 regions"));
    }
    Ok(regions
        .iter()
        .zip(states)
        .map(|(region, region_states)| {
            let states = region_states.iter().filter_map(|state| state.as_ref());
            let mut max_stack_slots = 0;
            let mut max_scope_depth = 0;
            let mut max_active_slots = 0;
            for state in states {
                max_stack_slots = max_stack_slots.max(state.stack.len());
                max_scope_depth = max_scope_depth.max(state.scopes.len());
                max_active_slots =
                    max_active_slots.max(state.stack.len().saturating_add(state.active_locals));
            }
            RegionBudgetSummary {
                max_stack_slots,
                max_scope_depth,
                root_local_slots: region.root_locals,
                max_active_slots,
            }
        })
        .collect())
}
