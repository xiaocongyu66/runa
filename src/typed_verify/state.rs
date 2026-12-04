use crate::semantic::{TypeDesc, TypeId};
use crate::{Error, ErrorKind, FunctionInfo, FunctionTypeInfo, Position};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalState {
    Uninit,
    Init(TypeId),
    Moved,
    Dropped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StackValue {
    pub(super) ty: TypeId,
    pub(super) owned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ScopeState {
    pub(super) id: usize,
    pub(super) local_slots: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FrameState {
    pub(super) stack: Vec<StackValue>,
    pub(super) locals: Vec<LocalState>,
    pub(super) scopes: Vec<ScopeState>,
    pub(super) active_locals: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RegionBudgetSummary {
    pub max_stack_slots: usize,
    pub max_scope_depth: usize,
    pub root_local_slots: usize,
    pub max_active_slots: usize,
}

pub(super) struct Region {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) locals: usize,
    pub(super) root_locals: usize,
    pub(super) local_types: Vec<TypeId>,
    pub(super) local_owns: Vec<bool>,
}

#[derive(Clone, Copy)]
pub(super) struct StepContext<'a> {
    pub(super) version: u16,
    pub(super) constant_count: usize,
    pub(super) functions: &'a [FunctionInfo],
    pub(super) signatures: &'a [FunctionTypeInfo],
    pub(super) types: &'a [TypeDesc],
    pub(super) records: &'a [crate::semantic::RecordLayout],
    pub(super) mutation_paths: &'a [Vec<u32>],
}

pub(super) fn invalid(message: &str) -> Error {
    Error::at(ErrorKind::Runtime, Position { line: 1, column: 1 }, message)
}

pub(super) fn merge_state(
    target: &mut Option<FrameState>,
    candidate: FrameState,
) -> Result<(), Error> {
    match target {
        None => {
            *target = Some(candidate);
            Ok(())
        }
        Some(existing) => {
            if existing.stack != candidate.stack {
                return Err(invalid("inconsistent stack types at control-flow merge"));
            }
            if existing.scopes != candidate.scopes
                || existing.active_locals != candidate.active_locals
            {
                return Err(invalid("inconsistent scope state at control-flow merge"));
            }
            for (old, new) in existing.locals.iter_mut().zip(candidate.locals) {
                match (*old, new) {
                    (LocalState::Uninit, LocalState::Uninit)
                    | (LocalState::Uninit, LocalState::Dropped)
                    | (LocalState::Dropped, LocalState::Uninit) => {
                        *old = LocalState::Uninit;
                    }
                    (LocalState::Init(a), LocalState::Init(b)) if a == b => {}
                    (LocalState::Dropped, _) | (_, LocalState::Dropped) => {
                        *old = LocalState::Dropped;
                    }
                    // A possibly moved value must remain unusable until a Store
                    // explicitly reinitializes it (including at loop headers).
                    (LocalState::Moved, _) | (_, LocalState::Moved) => {
                        *old = LocalState::Moved;
                    }
                    _ => *old = LocalState::Uninit,
                }
            }
            Ok(())
        }
    }
}

pub(super) fn pop_any(state: &mut FrameState, expected: TypeId) -> Result<StackValue, Error> {
    let actual = state
        .stack
        .pop()
        .ok_or_else(|| invalid("operand stack underflow"))?;
    if actual.ty != expected {
        return Err(invalid("operand type mismatch"));
    }
    Ok(actual)
}

pub(super) fn pop(state: &mut FrameState, expected: TypeId) -> Result<(), Error> {
    let actual = pop_any(state, expected)?;
    if actual.owned {
        return Err(invalid("owned operand is not allowed here"));
    }
    Ok(())
}

pub(super) fn pop_unowned(state: &mut FrameState) -> Result<StackValue, Error> {
    let value = state
        .stack
        .pop()
        .ok_or_else(|| invalid("operand stack underflow"))?;
    if value.owned {
        return Err(invalid("owned operand is not allowed here"));
    }
    Ok(value)
}

pub(super) fn push(state: &mut FrameState, ty: TypeId) {
    state.stack.push(StackValue { ty, owned: false });
}

pub(super) fn check_target(target: usize, region: &Region) -> Result<(), Error> {
    if target < region.start || target >= region.end {
        Err(invalid("jump crosses function boundary"))
    } else {
        Ok(())
    }
}

pub(super) fn mutation_result_type(
    mut current: TypeId,
    projections: impl IntoIterator<Item = u32>,
    types: &[TypeDesc],
    records: &[crate::semantic::RecordLayout],
    expected_indices: usize,
) -> Result<TypeId, Error> {
    let mut encoded_indices = 0;
    for projection in projections {
        current = if projection == u32::MAX {
            encoded_indices += 1;
            match types.get(current.0 as usize) {
                Some(TypeDesc::Array(element)) => *element,
                _ => return Err(invalid("index projection on non-array")),
            }
        } else {
            match types.get(current.0 as usize) {
                Some(TypeDesc::Record(record_id)) => records
                    .get(record_id.0 as usize)
                    .and_then(|layout| layout.fields.get(projection as usize))
                    .map(|field| field.ty)
                    .ok_or_else(|| invalid("record field projection out of bounds"))?,
                _ => return Err(invalid("field projection on non-record")),
            }
        };
    }
    if encoded_indices != expected_indices {
        return Err(invalid("mutation index count mismatch"));
    }
    Ok(current)
}
