use super::*;

fn scalar_types() -> Vec<TypeDesc> {
    vec![TypeDesc::Int, TypeDesc::Bool, TypeDesc::String]
}

fn verify(ops: &[TypedOp]) -> Result<Vec<RegionBudgetSummary>, Error> {
    verify_with_summary(VerifyInput {
        ops,
        types: &scalar_types(),
        constant_count: 0,
        local_count: 1,
        root_locals: &[0],
        local_types: &[TypeId(0)],
        local_owns: &[false],
        functions: &[],
        signatures: &[],
        records: &[],
        mutation_paths: &[],
    })
}

#[test]
fn v8_scope_proof_reports_depth_and_active_slot_peak() {
    let ops = [
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::ExitScope { scope_id: 0 },
        TypedOp::Halt,
    ];
    assert_eq!(
        verify(&ops).unwrap(),
        vec![RegionBudgetSummary {
            max_stack_slots: 1,
            max_scope_depth: 1,
            root_local_slots: 0,
            max_active_slots: 2,
        }]
    );
}

#[test]
fn an_entered_scope_must_be_left_or_returned_from() {
    let ops = [TypedOp::EnterScope {
        scope_id: 0,
        local_base: 0,
        local_slots: 1,
    }];
    assert!(verify(&ops).is_err());
}

#[test]
fn v8_rejects_unclosed_scope_fallthrough() {
    let ops = [
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::Int,
    ];
    assert!(verify(&ops).is_err());
}

#[test]
fn v8_rejects_wrong_scope_id_and_duplicate_active_scope() {
    let wrong_id = [
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::ExitScope { scope_id: 1 },
        TypedOp::Halt,
    ];
    assert!(verify(&wrong_id).is_err());

    let duplicate = [
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::ExitScope { scope_id: 0 },
        TypedOp::ExitScope { scope_id: 0 },
        TypedOp::Halt,
    ];
    assert!(verify(&duplicate).is_err());
}

#[test]
fn v8_rejects_unwind_to_non_ancestor_depth() {
    let ops = [
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::UnwindScopes { target_depth: 2 },
        TypedOp::Halt,
    ];
    assert!(verify(&ops).is_err());
}

#[test]
fn v8_rejects_scope_local_range_out_of_bounds() {
    let ops = [TypedOp::EnterScope {
        scope_id: 0,
        local_base: 1,
        local_slots: 1,
    }];
    assert!(verify(&ops).is_err());
}

#[test]
fn v8_rejects_branch_scope_stack_mismatch() {
    let ops = [
        TypedOp::Bool,
        TypedOp::BranchBool(4),
        TypedOp::EnterScope {
            scope_id: 0,
            local_base: 0,
            local_slots: 1,
        },
        TypedOp::Jump(5),
        TypedOp::Jump(5),
        TypedOp::Halt,
    ];
    assert!(verify(&ops).is_err());
}
