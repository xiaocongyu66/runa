use super::state::{
    FrameState, LocalState, Region, ScopeState, StepContext, check_target, invalid,
    mutation_result_type, pop, pop_unowned, push,
};
use crate::Error;
use crate::semantic::{TypeDesc, TypeId};

use super::functions::step_function;
use super::references::step_reference;

fn type_contains_fn(context: &StepContext<'_>, ty: TypeId) -> bool {
    match context.types.get(ty.0 as usize) {
        Some(TypeDesc::Fn { .. }) => true,
        Some(TypeDesc::Array(item)) => type_contains_fn(context, *item),
        Some(TypeDesc::Result { ok, err }) => {
            type_contains_fn(context, *ok) || type_contains_fn(context, *err)
        }
        Some(TypeDesc::Option(item)) => type_contains_fn(context, *item),
        Some(TypeDesc::Record(record)) => {
            context
                .records
                .get(record.0 as usize)
                .is_some_and(|layout| {
                    layout
                        .fields
                        .iter()
                        .any(|field| type_contains_fn(context, field.ty))
                })
        }
        Some(TypeDesc::Ref(_) | TypeDesc::WeakRef(_)) => false,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TypedOp {
    Int,
    Bool,
    Str(usize),
    Load(usize),
    Store(usize),
    Neg,
    Not,
    AssertBool,
    Add,
    FusedAddLocals {
        dst: usize,
        a: usize,
        b: usize,
    },
    FusedAddImmediate {
        dst: usize,
        src: usize,
    },
    ArrayNew {
        type_id: usize,
        count: usize,
    },
    RecordNew {
        record_id: usize,
        count: usize,
    },
    ArrayLen,
    ArrayGet,
    RecordGet {
        record_id: usize,
        field: usize,
    },
    DeepEq,
    NativeLength,
    NativeSlice {
        type_id: usize,
    },
    NativeJoin,
    NativeSplit {
        type_id: usize,
    },
    Mutate {
        slot: usize,
        indices: usize,
        path_len: usize,
        path: u64,
    },
    MutatePath {
        slot: usize,
        indices: usize,
        path_id: usize,
        path_len: usize,
    },
    Dup,
    ResultNew {
        type_id: usize,
        is_err: bool,
    },
    ResultIsOk,
    ResultPayload {
        type_id: usize,
        is_err: bool,
    },
    RefNew {
        result_type: usize,
    },
    RefGet {
        result_type: usize,
    },
    RefSet {
        result_type: usize,
    },
    WeakDowngrade {
        result_type: usize,
    },
    WeakUpgrade {
        result_type: usize,
    },
    OptionIsSome,
    OptionPayload {
        option_type: usize,
    },
    Pop,
    DropSlot(usize),
    OwnNew {
        type_id: usize,
    },
    OwnMove(usize),
    OwnClone(usize),
    OwnIndex(usize),
    OwnField {
        slot: usize,
        field: usize,
    },
    FunctionRef {
        template: usize,
    },
    MakeClosure {
        template: usize,
        count: usize,
        own: bool,
    },
    CallIndirect {
        type_id: usize,
        argc: usize,
    },
    EnterScope {
        scope_id: usize,
        local_base: usize,
        local_slots: usize,
    },
    ExitScope {
        scope_id: usize,
    },
    UnwindScopes {
        target_depth: usize,
    },
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Print,
    Jump(usize),
    BranchBool(usize),
    BranchKeep(usize),
    Call {
        function: usize,
        argc: usize,
    },
    Return,
    Halt,
}

pub(super) fn step(
    ip: usize,
    op: TypedOp,
    state: &mut FrameState,
    context: &StepContext<'_>,
    region: &Region,
) -> Result<Vec<(usize, FrameState)>, Error> {
    let StepContext {
        version,
        constant_count,
        functions,
        signatures,
        types,
        records,
        mutation_paths,
        ..
    } = *context;
    let int = TypeId(0);
    let bool_ty = TypeId(1);
    let next = || {
        let target = ip + 1;
        if target >= region.end {
            Err(invalid("control flow falls past region end"))
        } else {
            Ok(vec![target])
        }
    };
    match op {
        TypedOp::Int => push(state, int),
        TypedOp::Bool => push(state, bool_ty),
        TypedOp::Str(index) => {
            if index >= constant_count {
                return Err(invalid("constant index out of bounds"));
            }
            push(state, TypeId(2));
        }
        TypedOp::Load(slot) => {
            let ty = *state
                .locals
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            if region.local_owns.get(slot) == Some(&true) {
                return Err(invalid("owned local requires an ownership operation"));
            }
            match ty {
                LocalState::Init(t) => push(state, t),
                LocalState::Uninit => return Err(invalid("read of uninitialized local")),
                LocalState::Moved => return Err(invalid("read of moved local")),
                LocalState::Dropped => return Err(invalid("read of dropped local")),
            }
        }
        TypedOp::Store(slot) => {
            let value = state
                .stack
                .pop()
                .ok_or_else(|| invalid("operand stack underflow"))?;
            if state.locals.get(slot) == Some(&LocalState::Dropped) {
                return Err(invalid("store to dropped local"));
            }
            let expected = *region
                .local_types
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            if expected != value.ty {
                return Err(invalid("stored value type does not match local type"));
            }
            let owns = region.local_owns.get(slot).copied().unwrap_or(false);
            if value.owned != owns {
                return Err(invalid("store ownership does not match local ownership"));
            }
            if !owns && matches!(state.locals.get(slot), Some(LocalState::Moved)) {
                return Err(invalid("store to moved local"));
            }
            let slot_state = state
                .locals
                .get_mut(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            *slot_state = LocalState::Init(value.ty);
        }
        TypedOp::Neg => {
            pop(state, int)?;
            push(state, int);
        }
        TypedOp::Not => {
            pop(state, bool_ty)?;
            push(state, bool_ty);
        }
        TypedOp::AssertBool => {
            if state
                .stack
                .last()
                .is_none_or(|value| value.owned || value.ty != bool_ty)
            {
                return Err(invalid("logical operand must be Bool"));
            }
        }
        TypedOp::FusedAddLocals { dst, a, b } => {
            let source_a = *state
                .locals
                .get(a)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            let source_b = *state
                .locals
                .get(b)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            if [a, b, dst]
                .iter()
                .any(|slot| region.local_owns.get(*slot) == Some(&true))
                || source_a != LocalState::Init(int)
                || source_b != LocalState::Init(int)
            {
                return Err(invalid("fused add requires initialized Int locals"));
            }
            if region.local_types.get(dst) != Some(&int) {
                return Err(invalid("fused add destination must be Int"));
            }
            if state.locals.get(dst) == Some(&LocalState::Dropped) {
                return Err(invalid("fused add destination is dropped"));
            }
            let destination = state
                .locals
                .get_mut(dst)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            *destination = LocalState::Init(int);
        }
        TypedOp::FusedAddImmediate { dst, src } => {
            if region.local_owns.get(src) == Some(&true)
                || region.local_owns.get(dst) == Some(&true)
                || state.locals.get(src) != Some(&LocalState::Init(int))
            {
                return Err(invalid("fused add requires initialized Int local"));
            }
            if region.local_types.get(dst) != Some(&int) {
                return Err(invalid("fused add destination must be Int"));
            }
            if state.locals.get(dst) == Some(&LocalState::Dropped) {
                return Err(invalid("fused add destination is dropped"));
            }
            let destination = state
                .locals
                .get_mut(dst)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            *destination = LocalState::Init(int);
        }
        TypedOp::ArrayNew { type_id, count } => {
            let array_ty =
                TypeId(u32::try_from(type_id).map_err(|_| invalid("array type id out of bounds"))?);
            let element_ty = match types.get(type_id) {
                Some(TypeDesc::Array(element)) => *element,
                _ => return Err(invalid("array constructor requires Array type")),
            };
            if count > state.stack.len()
                || state.stack[state.stack.len() - count..]
                    .iter()
                    .any(|value| value.owned || value.ty != element_ty)
            {
                return Err(invalid("array constructor element type mismatch"));
            }
            state.stack.truncate(state.stack.len() - count);
            push(state, array_ty);
        }
        TypedOp::RecordNew { record_id, count } => {
            let layout = records
                .get(record_id)
                .ok_or_else(|| invalid("record layout index out of bounds"))?;
            if count != layout.fields.len() || count > state.stack.len() {
                return Err(invalid("record constructor field count mismatch"));
            }
            let start = state.stack.len() - count;
            if state.stack[start..]
                .iter()
                .zip(&layout.fields)
                .any(|(actual, field)| actual.owned || actual.ty != field.ty)
            {
                return Err(invalid("record constructor field type mismatch"));
            }
            state.stack.truncate(start);
            push(state, TypeId(3 + record_id as u32));
        }
        TypedOp::ArrayLen => {
            let array = pop_unowned(state)?;
            if !matches!(types.get(array.ty.0 as usize), Some(TypeDesc::Array(_))) {
                return Err(invalid("length requires Array"));
            }
            push(state, int);
        }
        TypedOp::ArrayGet => {
            pop(state, int)?;
            let array = pop_unowned(state)?;
            let element = match types.get(array.ty.0 as usize) {
                Some(TypeDesc::Array(element)) => *element,
                _ => return Err(invalid("index requires Array")),
            };
            push(state, element);
        }
        TypedOp::RecordGet { record_id, field } => {
            let record = pop_unowned(state)?;
            if record.ty != TypeId(3 + record_id as u32) {
                return Err(invalid("record field access type mismatch"));
            }
            let field_ty = records
                .get(record_id)
                .and_then(|layout| layout.fields.get(field))
                .map(|f| f.ty)
                .ok_or_else(|| invalid("record field index out of bounds"))?;
            push(state, field_ty);
        }
        TypedOp::NativeLength => {
            let value = pop_unowned(state)?;
            if value.ty != TypeId(2)
                && !matches!(types.get(value.ty.0 as usize), Some(TypeDesc::Array(_)))
            {
                return Err(invalid("native length requires String or Array"));
            }
            push(state, int);
        }
        TypedOp::NativeSlice { type_id } => {
            pop(state, int)?;
            pop(state, int)?;
            let value = pop_unowned(state)?;
            let result = TypeId(
                u32::try_from(type_id)
                    .map_err(|_| invalid("native slice type id out of bounds"))?,
            );
            if result != value.ty
                || (result != TypeId(2) && !matches!(types.get(type_id), Some(TypeDesc::Array(_))))
            {
                return Err(invalid("native slice type mismatch"));
            }
            push(state, result);
        }
        TypedOp::NativeJoin => {
            pop(state, TypeId(2))?;
            let values = pop_unowned(state)?;
            if !matches!(
                types.get(values.ty.0 as usize),
                Some(TypeDesc::Array(element)) if *element == TypeId(2)
            ) {
                return Err(invalid("native join requires [String]"));
            }
            push(state, TypeId(2));
        }
        TypedOp::NativeSplit { type_id } => {
            pop(state, TypeId(2))?;
            pop(state, TypeId(2))?;
            let result = TypeId(
                u32::try_from(type_id)
                    .map_err(|_| invalid("native split type id out of bounds"))?,
            );
            if !matches!(
                types.get(type_id),
                Some(TypeDesc::Array(element)) if *element == TypeId(2)
            ) {
                return Err(invalid("native split result must be [String]"));
            }
            push(state, result);
        }
        TypedOp::Mutate {
            slot,
            indices,
            path_len,
            path,
        } => {
            if region.local_owns.get(slot) == Some(&true) {
                return Err(invalid("mutation requires a borrowed local"));
            }
            if path_len == 0
                || path_len > 15
                || indices > path_len
                || indices > state.stack.len().saturating_sub(1)
            {
                return Err(invalid("mutation operand stack underflow"));
            }
            let value = pop_unowned(state)?;
            for _ in 0..indices {
                pop(state, int)?;
            }
            let target = *state
                .locals
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            let mut current = match target {
                LocalState::Init(ty) => ty,
                LocalState::Uninit => return Err(invalid("mutation of uninitialized local")),
                LocalState::Moved => return Err(invalid("mutation of moved local")),
                LocalState::Dropped => return Err(invalid("mutation of dropped local")),
            };
            let projections = (0..path_len).map(move |position| {
                let projection = (path >> (position * 4)) & 0xf;
                if projection == 0xf {
                    u32::MAX
                } else {
                    projection as u32
                }
            });
            current = mutation_result_type(current, projections, types, records, indices)?;
            if path >> (path_len * 4) != 0 || value.ty != current {
                return Err(invalid("mutation path or value type mismatch"));
            }
        }
        TypedOp::MutatePath {
            slot,
            indices,
            path_id,
            path_len,
        } => {
            if region.local_owns.get(slot) == Some(&true) {
                return Err(invalid("mutation requires a borrowed local"));
            }
            if region.local_owns.get(slot) == Some(&true) {
                return Err(invalid("mutation requires a borrowed local"));
            }
            if path_len == 0 || indices > path_len || indices > state.stack.len().saturating_sub(1)
            {
                return Err(invalid("mutation operand stack underflow"));
            }
            let value = pop_unowned(state)?;
            for _ in 0..indices {
                pop(state, int)?;
            }
            let target = *state
                .locals
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            let mut current = match target {
                LocalState::Init(ty) => ty,
                LocalState::Uninit => return Err(invalid("mutation of uninitialized local")),
                LocalState::Moved => return Err(invalid("mutation of moved local")),
                LocalState::Dropped => return Err(invalid("mutation of dropped local")),
            };
            let encoded_path = mutation_paths
                .get(path_id)
                .ok_or_else(|| invalid("extended mutation path id out of bounds"))?;
            if encoded_path.len() != path_len {
                return Err(invalid("extended mutation path metadata mismatch"));
            }
            current = mutation_result_type(
                current,
                encoded_path.iter().copied(),
                types,
                records,
                indices,
            )?;
            if value.ty != current {
                return Err(invalid("mutation path or value type mismatch"));
            }
        }
        TypedOp::Dup => {
            let value = *state
                .stack
                .last()
                .ok_or_else(|| invalid("operand stack underflow"))?;
            if value.owned {
                return Err(invalid("cannot duplicate an owned operand"));
            }
            push(state, value.ty);
        }
        TypedOp::ResultNew { type_id, is_err } => {
            let result = TypeId(
                u32::try_from(type_id).map_err(|_| invalid("Result type id out of bounds"))?,
            );
            let payload = match types.get(type_id) {
                Some(TypeDesc::Result { ok, err }) => {
                    if is_err {
                        *err
                    } else {
                        *ok
                    }
                }
                _ => return Err(invalid("Result constructor requires Result type")),
            };
            pop(state, payload)?;
            push(state, result);
        }
        TypedOp::ResultIsOk => {
            let value = pop_unowned(state)?;
            if !matches!(
                types.get(value.ty.0 as usize),
                Some(TypeDesc::Result { .. })
            ) {
                return Err(invalid("Result test requires Result"));
            }
            push(state, bool_ty);
        }
        TypedOp::ResultPayload { type_id, is_err } => {
            let result = TypeId(
                u32::try_from(type_id).map_err(|_| invalid("Result type id out of bounds"))?,
            );
            let payload = match types.get(type_id) {
                Some(TypeDesc::Result { ok, err }) => {
                    if is_err {
                        *err
                    } else {
                        *ok
                    }
                }
                _ => return Err(invalid("Result payload requires Result type")),
            };
            pop(state, result)?;
            push(state, payload);
        }
        TypedOp::OwnNew { type_id } => {
            require_v6(context.version)?;
            let ty =
                TypeId(u32::try_from(type_id).map_err(|_| invalid("owned type id out of bounds"))?);
            if ty.0 as usize >= types.len() {
                return Err(invalid("owned type id out of bounds"));
            }
            pop(state, ty)?;
            state
                .stack
                .push(super::state::StackValue { ty, owned: true });
        }
        TypedOp::OwnMove(slot) | TypedOp::OwnClone(slot) => {
            require_v6(context.version)?;
            if region.local_owns.get(slot) != Some(&true) {
                return Err(invalid("ownership operation requires an owned local"));
            }
            let local = *state
                .locals
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?;
            let LocalState::Init(ty) = local else {
                return Err(invalid("ownership read requires an initialized local"));
            };
            state
                .stack
                .push(super::state::StackValue { ty, owned: true });
            if matches!(op, TypedOp::OwnMove(_)) {
                state.locals[slot] = LocalState::Moved;
            }
        }
        TypedOp::OwnIndex(slot) => {
            require_v6(context.version)?;
            if region.local_owns.get(slot) != Some(&true) {
                return Err(invalid("ownership operation requires an owned local"));
            }
            pop(state, int)?;
            let LocalState::Init(ty) = *state
                .locals
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?
            else {
                return Err(invalid("ownership read requires an initialized local"));
            };
            let Some(TypeDesc::Array(element)) = types.get(ty.0 as usize) else {
                return Err(invalid("owned index requires Array"));
            };
            push(state, *element);
        }
        TypedOp::OwnField { slot, field } => {
            require_v6(context.version)?;
            if region.local_owns.get(slot) != Some(&true) {
                return Err(invalid("ownership operation requires an owned local"));
            }
            let LocalState::Init(ty) = *state
                .locals
                .get(slot)
                .ok_or_else(|| invalid("local index out of bounds"))?
            else {
                return Err(invalid("ownership read requires an initialized local"));
            };
            let Some(TypeDesc::Record(record_id)) = types.get(ty.0 as usize) else {
                return Err(invalid("owned field requires Record"));
            };
            let field_ty = records
                .get(record_id.0 as usize)
                .and_then(|layout| layout.fields.get(field))
                .map(|field| field.ty)
                .ok_or_else(|| invalid("owned field index out of bounds"))?;
            push(state, field_ty);
        }
        TypedOp::EnterScope {
            scope_id,
            local_base,
            local_slots,
        } => {
            if version != crate::bytecode::V8 {
                return Err(invalid("scope operations require V8"));
            }
            if local_base
                .checked_add(local_slots)
                .is_none_or(|end| end > state.locals.len())
            {
                return Err(invalid("scope local slot range out of bounds"));
            }
            if state.scopes.iter().any(|scope| scope.id == scope_id) {
                return Err(invalid("duplicate active scope id"));
            }
            state.active_locals = state
                .active_locals
                .checked_add(local_slots)
                .ok_or_else(|| invalid("scope local slot count overflow"))?;
            state.scopes.push(ScopeState {
                id: scope_id,
                local_slots,
            });
        }
        TypedOp::ExitScope { scope_id } => {
            if version != crate::bytecode::V8 {
                return Err(invalid("scope operations require V8"));
            }
            let scope = state
                .scopes
                .pop()
                .ok_or_else(|| invalid("exit scope without an active scope"))?;
            if scope.id != scope_id {
                return Err(invalid("exit scope id mismatch"));
            }
            state.active_locals = state
                .active_locals
                .checked_sub(scope.local_slots)
                .ok_or_else(|| invalid("scope local slot accounting underflow"))?;
        }
        TypedOp::UnwindScopes { target_depth } => {
            if version != crate::bytecode::V8 {
                return Err(invalid("scope operations require V8"));
            }
            if target_depth > state.scopes.len() {
                return Err(invalid("scope unwind target is not an ancestor"));
            }
            while state.scopes.len() > target_depth {
                let scope = state
                    .scopes
                    .pop()
                    .ok_or_else(|| invalid("invalid scope unwind state"))?;
                state.active_locals = state
                    .active_locals
                    .checked_sub(scope.local_slots)
                    .ok_or_else(|| invalid("scope local slot accounting underflow"))?;
            }
        }
        TypedOp::FunctionRef { .. }
        | TypedOp::MakeClosure { .. }
        | TypedOp::CallIndirect { .. } => step_function(op, state, context)?,
        TypedOp::RefNew { .. }
        | TypedOp::RefGet { .. }
        | TypedOp::RefSet { .. }
        | TypedOp::WeakDowngrade { .. }
        | TypedOp::WeakUpgrade { .. }
        | TypedOp::OptionIsSome
        | TypedOp::OptionPayload { .. }
        | TypedOp::Pop
        | TypedOp::DropSlot(_) => step_reference(op, state, context)?,
        TypedOp::DeepEq => {
            let rhs = pop_unowned(state)?;
            let lhs = pop_unowned(state)?;
            if lhs != rhs {
                return Err(invalid("equality operand type mismatch"));
            }
            if type_contains_fn(context, lhs.ty) {
                return Err(invalid("function values do not support deep equality"));
            }
            push(state, bool_ty);
        }
        TypedOp::Add | TypedOp::Sub | TypedOp::Mul | TypedOp::Div | TypedOp::Mod => {
            pop(state, int)?;
            pop(state, int)?;
            push(state, int);
        }
        TypedOp::Eq | TypedOp::Ne => {
            let rhs = pop_unowned(state)?;
            let lhs = pop_unowned(state)?;
            if lhs != rhs {
                return Err(invalid("equality operand type mismatch"));
            }
            if type_contains_fn(context, lhs.ty) {
                return Err(invalid("function values do not support equality"));
            }
            push(state, bool_ty);
        }
        TypedOp::Lt | TypedOp::Le | TypedOp::Gt | TypedOp::Ge => {
            pop(state, int)?;
            pop(state, int)?;
            push(state, bool_ty);
        }
        TypedOp::Print => {
            pop_unowned(state)?;
        }
        TypedOp::Jump(target) => {
            check_target(target, region)?;
            return Ok(vec![(target, state.clone())]);
        }
        TypedOp::BranchBool(target) => {
            pop(state, bool_ty)?;
            check_target(target, region)?;
            let mut successors = next()?;
            successors.push(target);
            return Ok(successors
                .into_iter()
                .map(|successor| (successor, state.clone()))
                .collect());
        }
        TypedOp::BranchKeep(target) => {
            let condition = pop_unowned(state)?;
            if condition.ty != bool_ty {
                return Err(invalid("short-circuit branch requires Bool"));
            }
            check_target(target, region)?;
            let fallthrough = ip + 1;
            if fallthrough >= region.end {
                return Err(invalid("control flow falls past region end"));
            }
            let mut branch_state = state.clone();
            let fallthrough_state = state.clone();
            branch_state.stack.push(super::state::StackValue {
                ty: bool_ty,
                owned: false,
            });
            return Ok(vec![
                (target, branch_state),
                (fallthrough, fallthrough_state),
            ]);
        }
        TypedOp::Call { function, argc } => {
            if version >= crate::bytecode::V7
                && signatures
                    .get(function)
                    .is_some_and(|signature| signature.is_closure && !signature.captures.is_empty())
            {
                return Err(invalid("direct call of a capturing closure template"));
            }
            let info = functions
                .get(function)
                .ok_or_else(|| invalid("function index out of bounds"))?;
            let sig = signatures
                .get(function)
                .ok_or_else(|| invalid("function signature missing"))?;
            if argc != info.params || state.stack.len() < argc {
                return Err(invalid("invalid call argument stack effect"));
            }
            let base = state.stack.len() - argc;
            for (i, param) in sig.params.iter().enumerate() {
                let value = state.stack[base + i];
                if value.ty != *param || value.owned != sig.param_owns[i] {
                    return Err(invalid("call argument type or ownership mismatch"));
                }
            }
            state.stack.truncate(base);
            state.stack.push(super::state::StackValue {
                ty: sig.result,
                owned: sig.result_own,
            });
        }
        TypedOp::Return => {
            let function_index = functions
                .iter()
                .position(|f| f.entry == region.start)
                .ok_or_else(|| invalid("return outside function region"))?;
            // Early returns may discard operand temporaries; the VM truncates to the frame base.
            let signature = &signatures[function_index];
            let value = state
                .stack
                .last()
                .copied()
                .ok_or_else(|| invalid("invalid return stack type"))?;
            if value.ty != signature.result || value.owned != signature.result_own {
                return Err(invalid("invalid return stack type or ownership"));
            }
            return Ok(Vec::new());
        }
        TypedOp::Halt => {
            if region.start != 0 {
                return Err(invalid("halt inside function region"));
            }
            if state.stack.iter().any(|value| value.owned) {
                return Err(invalid("main result cannot be owned"));
            }
            return Ok(Vec::new());
        }
    }
    Ok(next()?
        .into_iter()
        .map(|target| (target, state.clone()))
        .collect())
}

fn require_v6(version: u16) -> Result<(), Error> {
    if matches!(
        version,
        crate::bytecode::V6 | crate::bytecode::V7 | crate::bytecode::V8
    ) {
        Ok(())
    } else {
        Err(invalid("ownership operations require V6"))
    }
}
