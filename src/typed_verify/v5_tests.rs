use super::*;

fn reference_types() -> Vec<TypeDesc> {
    vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Ref(TypeId(0)),
        TypeDesc::Result {
            ok: TypeId(0),
            err: TypeId(2),
        },
        TypeDesc::WeakRef(TypeId(0)),
        TypeDesc::Option(TypeId(3)),
        TypeDesc::Ref(TypeId(1)),
        TypeDesc::Option(TypeId(0)),
    ]
}

fn check_refs(ops: &[TypedOp], local_count: usize, local_types: &[TypeId]) -> Result<(), Error> {
    verify(VerifyInput {
        version: crate::bytecode::V5,
        ops,
        types: &reference_types(),
        constant_count: 0,
        local_count,
        root_locals: &[],
        local_types,
        functions: &[],
        signatures: &[],
        records: &[],
        local_owns: &vec![false; local_count],
        mutation_paths: &[],
    })
}

#[test]
fn references_and_options_have_strict_stack_effects() {
    let cases = [
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::Pop,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::RefGet { result_type: 4 },
            TypedOp::ResultPayload {
                type_id: 4,
                is_err: false,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::Dup,
            TypedOp::Int,
            TypedOp::RefSet { result_type: 4 },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::WeakDowngrade { result_type: 5 },
            TypedOp::WeakUpgrade { result_type: 6 },
            TypedOp::Dup,
            TypedOp::OptionPayload { option_type: 6 },
            TypedOp::Print,
            TypedOp::OptionIsSome,
            TypedOp::Print,
            TypedOp::Halt,
        ],
    ];
    for ops in cases {
        check_refs(&ops, 0, &[]).unwrap();
    }
}

#[test]
fn reference_ops_reject_wrong_types_tags_and_underflow() {
    let invalid = [
        vec![TypedOp::RefNew { result_type: 3 }, TypedOp::Halt],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 0 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Bool,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew {
                result_type: usize::MAX,
            },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 8 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefGet { result_type: 4 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::RefSet { result_type: 4 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::Dup,
            TypedOp::Bool,
            TypedOp::RefSet { result_type: 4 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::WeakDowngrade { result_type: 3 },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::RefNew { result_type: 3 },
            TypedOp::WeakDowngrade { result_type: 5 },
            TypedOp::WeakUpgrade { result_type: 8 },
            TypedOp::Halt,
        ],
        vec![TypedOp::Int, TypedOp::OptionIsSome, TypedOp::Halt],
        vec![
            TypedOp::Int,
            TypedOp::OptionPayload { option_type: 6 },
            TypedOp::Halt,
        ],
    ];
    for ops in invalid {
        assert!(check_refs(&ops, 0, &[]).is_err(), "accepted {ops:?}");
    }
}

#[test]
fn pop_requires_a_value_and_only_removes_the_top() {
    check_refs(
        &[
            TypedOp::Int,
            TypedOp::Bool,
            TypedOp::Pop,
            TypedOp::Neg,
            TypedOp::Print,
            TypedOp::Halt,
        ],
        0,
        &[],
    )
    .unwrap();
    assert!(check_refs(&[TypedOp::Pop, TypedOp::Halt], 0, &[]).is_err());
    assert!(
        check_refs(
            &[
                TypedOp::Int,
                TypedOp::Pop,
                TypedOp::Pop,
                TypedOp::Print,
                TypedOp::Halt
            ],
            0,
            &[],
        )
        .is_err()
    );
}

#[test]
fn drop_slot_rejects_read_store_and_out_of_bounds_but_is_idempotent() {
    check_refs(
        &[
            TypedOp::Int,
            TypedOp::Store(0),
            TypedOp::DropSlot(0),
            TypedOp::Halt,
        ],
        1,
        &[TypeId(0)],
    )
    .unwrap();
    for suffix in [
        vec![TypedOp::Load(0), TypedOp::Halt],
        vec![TypedOp::Int, TypedOp::Store(0), TypedOp::Halt],
        vec![TypedOp::DropSlot(1), TypedOp::Halt],
    ] {
        let mut ops = vec![TypedOp::Int, TypedOp::Store(0), TypedOp::DropSlot(0)];
        ops.extend(suffix);
        assert!(
            check_refs(&ops, 1, &[TypeId(0)]).is_err(),
            "accepted {ops:?}"
        );
    }
    check_refs(
        &[
            TypedOp::Int,
            TypedOp::Store(0),
            TypedOp::DropSlot(0),
            TypedOp::DropSlot(0),
            TypedOp::Halt,
        ],
        1,
        &[TypeId(0)],
    )
    .unwrap();
    assert!(check_refs(&[TypedOp::DropSlot(0), TypedOp::Halt], 0, &[]).is_err());
}

#[test]
fn loops_allow_store_after_uninit_dropped_merges() {
    // The loop header is first reached with Uninit, then with Dropped.
    let uninit_first = [
        TypedOp::Bool,
        TypedOp::BranchBool(6),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::DropSlot(0),
        TypedOp::Jump(2),
        TypedOp::Halt,
    ];
    check_refs(&uninit_first, 1, &[TypeId(0)]).unwrap();

    // The worklist reaches the same header with Dropped before Uninit.
    let dropped_first = [
        TypedOp::Bool,
        TypedOp::BranchBool(4),
        TypedOp::DropSlot(0),
        TypedOp::Jump(5),
        TypedOp::Jump(5),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::DropSlot(0),
        TypedOp::Bool,
        TypedOp::BranchBool(13),
        TypedOp::Jump(5),
        TypedOp::Halt,
    ];
    check_refs(&dropped_first, 1, &[TypeId(0)]).unwrap();
}

#[test]
fn dropped_dominates_at_control_flow_merges() {
    let ops = [
        TypedOp::Bool,
        TypedOp::BranchBool(6),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::DropSlot(0),
        TypedOp::Jump(8),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::Load(0),
        TypedOp::Halt,
    ];
    assert!(check_refs(&ops, 1, &[TypeId(0)]).is_err());
    let reverse = [
        TypedOp::Bool,
        TypedOp::BranchBool(5),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::DropSlot(0),
        TypedOp::Load(0),
        TypedOp::Halt,
    ];
    assert!(check_refs(&reverse, 1, &[TypeId(0)]).is_err());
}
