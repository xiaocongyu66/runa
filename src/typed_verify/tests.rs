use super::*;

use crate::vm::native::native_id;

fn scalar_types() -> Vec<TypeDesc> {
    vec![TypeDesc::Int, TypeDesc::Bool, TypeDesc::String]
}

#[allow(clippy::too_many_arguments)]
fn check(
    ops: &[TypedOp],
    types: &[TypeDesc],
    constant_count: usize,
    local_count: usize,
    local_types: &[TypeId],
    functions: &[FunctionInfo],
    signatures: &[FunctionTypeInfo],
    records: &[crate::semantic::RecordLayout],
) -> Result<(), Error> {
    verify(VerifyInput {
        ops,
        types,
        constant_count,
        local_count,
        root_locals: &[],
        local_types,
        functions,
        signatures,
        records,
        local_owns: &vec![false; local_count],
        mutation_paths: &[],
    })
}

#[test]
fn accepts_simple_int_program() {
    let ops = [
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::Load(0),
        TypedOp::Print,
        TypedOp::Halt,
    ];
    assert!(check(&ops, &scalar_types(), 0, 1, &[TypeId(0)], &[], &[], &[]).is_ok());
}

#[test]
fn rejects_uninitialized_local_read() {
    let ops = [TypedOp::Halt, TypedOp::Load(0), TypedOp::Return];
    let function = [FunctionInfo {
        id: 0,
        entry: 1,
        end: 3,
        params: 0,
        locals: 1,
    }];
    let signature = [FunctionTypeInfo {
        params: vec![],
        result: TypeId(0),
        param_owns: Vec::new(),
        result_own: false,
        local_owns: vec![false; 1],
        locals: vec![TypeId(0)],
        value_type: TypeId(0),
        is_closure: false,
        captures: Vec::new(),
    }];
    assert!(check(&ops, &scalar_types(), 0, 0, &[], &function, &signature, &[]).is_err());
}

#[test]
fn rejects_type_mismatch() {
    let ops = [
        TypedOp::Bool,
        TypedOp::Store(0),
        TypedOp::Load(0),
        TypedOp::Neg,
        TypedOp::Halt,
    ];
    assert!(check(&ops, &scalar_types(), 0, 1, &[TypeId(0)], &[], &[], &[]).is_err());
}

#[test]
fn short_circuit_branch_models_pop_and_keep_edges() {
    let and_ops = [
        TypedOp::Bool,
        TypedOp::BranchKeep(4),
        TypedOp::Bool,
        TypedOp::Jump(4),
        TypedOp::Print,
        TypedOp::Halt,
    ];
    assert!(check(&and_ops, &scalar_types(), 0, 0, &[], &[], &[], &[]).is_ok());
    let or_ops = [
        TypedOp::Bool,
        TypedOp::BranchKeep(4),
        TypedOp::Bool,
        TypedOp::Jump(4),
        TypedOp::Print,
        TypedOp::Halt,
    ];
    assert!(check(&or_ops, &scalar_types(), 0, 0, &[], &[], &[], &[]).is_ok());
}

#[test]
fn checks_call_arguments_and_return_type() {
    let functions = [FunctionInfo {
        id: 0,
        entry: 2,
        end: 4,
        params: 1,
        locals: 1,
    }];
    let signatures = [FunctionTypeInfo {
        params: vec![TypeId(0)],
        result: TypeId(0),
        param_owns: vec![false; 1],
        result_own: false,
        local_owns: vec![false; 1],
        locals: vec![TypeId(0)],
        value_type: TypeId(0),
        is_closure: false,
        captures: Vec::new(),
    }];
    let wrong_argument = [
        TypedOp::Bool,
        TypedOp::Call {
            function: 0,
            argc: 1,
        },
        TypedOp::Halt,
        TypedOp::Load(0),
        TypedOp::Return,
    ];
    assert!(
        check(
            &wrong_argument,
            &scalar_types(),
            0,
            0,
            &[],
            &functions,
            &signatures,
            &[]
        )
        .is_err()
    );
    let wrong_return = [TypedOp::Halt, TypedOp::Bool, TypedOp::Return];
    let one_function = [FunctionInfo {
        id: 0,
        entry: 1,
        end: 3,
        params: 0,
        locals: 0,
    }];
    let int_result = [FunctionTypeInfo {
        params: vec![],
        result: TypeId(0),
        param_owns: Vec::new(),
        result_own: false,
        local_owns: Vec::new(),
        locals: vec![],
        value_type: TypeId(0),
        is_closure: false,
        captures: Vec::new(),
    }];
    assert!(
        check(
            &wrong_return,
            &scalar_types(),
            0,
            0,
            &[],
            &one_function,
            &int_result,
            &[]
        )
        .is_err()
    );
}

#[test]
fn return_accepts_discardable_operand_prefix() {
    let functions = [FunctionInfo {
        id: 0,
        entry: 1,
        end: 4,
        params: 0,
        locals: 0,
    }];
    let signatures = [FunctionTypeInfo {
        params: vec![],
        result: TypeId(0),
        param_owns: Vec::new(),
        result_own: false,
        local_owns: Vec::new(),
        locals: vec![],
        value_type: TypeId(0),
        is_closure: false,
        captures: Vec::new(),
    }];
    let valid = [TypedOp::Halt, TypedOp::Int, TypedOp::Int, TypedOp::Return];
    check(
        &valid,
        &scalar_types(),
        0,
        0,
        &[],
        &functions,
        &signatures,
        &[],
    )
    .unwrap();
    let invalid = [TypedOp::Halt, TypedOp::Int, TypedOp::Bool, TypedOp::Return];
    assert!(
        check(
            &invalid,
            &scalar_types(),
            0,
            0,
            &[],
            &functions,
            &signatures,
            &[]
        )
        .is_err()
    );
}

#[test]
fn rejects_unreachable_malformed_instruction() {
    let ops = [TypedOp::Halt, TypedOp::Bool, TypedOp::Neg];
    assert!(check(&ops, &scalar_types(), 0, 0, &[], &[], &[], &[]).is_err());
}

#[test]
fn accepts_distinct_types_in_separate_v2_slots() {
    let ops = [
        TypedOp::Bool,
        TypedOp::Store(0),
        TypedOp::Int,
        TypedOp::Store(1),
        TypedOp::Load(0),
        TypedOp::Print,
        TypedOp::Load(1),
        TypedOp::Print,
        TypedOp::Halt,
    ];
    assert!(
        check(
            &ops,
            &scalar_types(),
            0,
            2,
            &[TypeId(1), TypeId(0)],
            &[],
            &[],
            &[]
        )
        .is_ok()
    );
}

#[test]
fn rejects_store_type_that_disagrees_with_local_metadata() {
    let ops = [TypedOp::Int, TypedOp::Store(0), TypedOp::Halt];
    assert!(check(&ops, &scalar_types(), 0, 1, &[TypeId(1)], &[], &[], &[]).is_err());
}

#[test]
fn local_initialized_on_only_one_branch_is_uninitialized_after_merge() {
    let ops = [
        TypedOp::Bool,
        TypedOp::BranchBool(4),
        TypedOp::Int,
        TypedOp::Store(0),
        TypedOp::Jump(5),
        TypedOp::Load(0),
        TypedOp::Halt,
    ];
    assert!(check(&ops, &scalar_types(), 0, 1, &[TypeId(0)], &[], &[], &[]).is_err());
}

#[test]
fn mutation_typed_verifier_checks_leaf_and_path_shape() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Record(crate::semantic::RecordId(0)),
        TypeDesc::Array(TypeId(3)),
    ];
    let records = vec![crate::semantic::RecordLayout {
        name: "Point".to_string(),
        fields: vec![crate::semantic::RecordFieldLayout {
            name: "x".to_string(),
            ty: TypeId(0),
        }],
    }];
    let initialize = |local_type: TypeId, mut ops: Vec<TypedOp>| {
        let mut prefix = vec![
            TypedOp::Int,
            TypedOp::RecordNew {
                record_id: 0,
                count: 1,
            },
        ];
        if local_type == TypeId(4) {
            prefix.push(TypedOp::ArrayNew {
                type_id: 4,
                count: 1,
            });
        }
        prefix.push(TypedOp::Store(0));
        prefix.append(&mut ops);
        prefix
    };
    let valid = initialize(
        TypeId(3),
        vec![
            TypedOp::Int,
            TypedOp::Mutate {
                slot: 0,
                indices: 0,
                path_len: 1,
                path: 0,
            },
            TypedOp::Halt,
        ],
    );
    check(&valid, &types, 0, 1, &[TypeId(3)], &[], &[], &records).unwrap();

    let mixed = initialize(
        TypeId(4),
        vec![
            TypedOp::Int,
            TypedOp::Int,
            TypedOp::Mutate {
                slot: 0,
                indices: 1,
                path_len: 2,
                path: 0xf,
            },
            TypedOp::Halt,
        ],
    );
    assert!(check(&mixed, &types, 0, 1, &[TypeId(4)], &[], &[], &records).is_ok());

    let invalid_cases = [
        (
            vec![
                TypedOp::Bool,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 0,
                    path_len: 1,
                    path: 0,
                },
                TypedOp::Halt,
            ],
            TypeId(3),
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 0,
                    path_len: 1,
                    path: 0,
                },
                TypedOp::Halt,
            ],
            TypeId(4),
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::Int,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 1,
                    path_len: 1,
                    path: 0xf,
                },
                TypedOp::Halt,
            ],
            TypeId(3),
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 0,
                    path_len: 0,
                    path: 0,
                },
                TypedOp::Halt,
            ],
            TypeId(3),
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 0,
                    path_len: 16,
                    path: 0,
                },
                TypedOp::Halt,
            ],
            TypeId(3),
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::Int,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 1,
                    path_len: 1,
                    path: 0,
                },
                TypedOp::Halt,
            ],
            TypeId(3),
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::Mutate {
                    slot: 0,
                    indices: 0,
                    path_len: 1,
                    path: 0x10,
                },
                TypedOp::Halt,
            ],
            TypeId(3),
        ),
    ];
    for (ops, local_type) in invalid_cases {
        let ops = initialize(local_type, ops);
        assert!(check(&ops, &types, 0, 1, &[local_type], &[], &[], &records).is_err());
    }
}

#[test]
fn extended_mutation_typed_verifier_checks_path_metadata_and_types() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Record(crate::semantic::RecordId(0)),
    ];
    let records = vec![crate::semantic::RecordLayout {
        name: "Wide".to_string(),
        fields: (0..17)
            .map(|index| crate::semantic::RecordFieldLayout {
                name: format!("f{index}"),
                ty: TypeId(0),
            })
            .collect(),
    }];
    let mut prefix = vec![TypedOp::Int; 17];
    prefix.push(TypedOp::RecordNew {
        record_id: 0,
        count: 17,
    });
    prefix.push(TypedOp::Store(0));
    let verify_ops = |suffix: Vec<TypedOp>, paths: &[Vec<u32>]| {
        let mut ops = prefix.clone();
        ops.extend(suffix);
        verify(VerifyInput {
            ops: &ops,
            types: &types,
            constant_count: 0,
            local_count: 1,
            root_locals: &[],
            local_types: &[TypeId(3)],
            functions: &[],
            signatures: &[],
            records: &records,
            local_owns: &[false; 1],
            mutation_paths: paths,
        })
    };

    verify_ops(
        vec![
            TypedOp::Int,
            TypedOp::MutatePath {
                slot: 0,
                indices: 0,
                path_id: 0,
                path_len: 1,
            },
            TypedOp::Halt,
        ],
        &[vec![15]],
    )
    .unwrap();

    let invalid_cases = [
        (
            vec![
                TypedOp::Int,
                TypedOp::MutatePath {
                    slot: 0,
                    indices: 0,
                    path_id: 1,
                    path_len: 1,
                },
                TypedOp::Halt,
            ],
            vec![vec![15]],
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::MutatePath {
                    slot: 0,
                    indices: 0,
                    path_id: 0,
                    path_len: 2,
                },
                TypedOp::Halt,
            ],
            vec![vec![15]],
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::MutatePath {
                    slot: 0,
                    indices: 0,
                    path_id: 0,
                    path_len: 1,
                },
                TypedOp::Halt,
            ],
            vec![vec![17]],
        ),
        (
            vec![
                TypedOp::Bool,
                TypedOp::MutatePath {
                    slot: 0,
                    indices: 0,
                    path_id: 0,
                    path_len: 1,
                },
                TypedOp::Halt,
            ],
            vec![vec![15]],
        ),
        (
            vec![
                TypedOp::Int,
                TypedOp::MutatePath {
                    slot: 0,
                    indices: 0,
                    path_id: 0,
                    path_len: 1,
                },
                TypedOp::Halt,
            ],
            vec![vec![u32::MAX]],
        ),
    ];
    for (ops, paths) in invalid_cases {
        assert!(verify_ops(ops, &paths).is_err());
    }
}

#[test]
fn result_typed_verifier_checks_constructors_tests_and_payloads() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Result {
            ok: TypeId(0),
            err: TypeId(2),
        },
    ];
    let valid = [
        TypedOp::Int,
        TypedOp::ResultNew {
            type_id: 3,
            is_err: false,
        },
        TypedOp::Dup,
        TypedOp::ResultIsOk,
        TypedOp::Print,
        TypedOp::ResultPayload {
            type_id: 3,
            is_err: false,
        },
        TypedOp::Print,
        TypedOp::Halt,
    ];
    check(&valid, &types, 0, 0, &[], &[], &[], &[]).unwrap();

    for ops in [
        vec![
            TypedOp::Bool,
            TypedOp::ResultNew {
                type_id: 3,
                is_err: false,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::ResultIsOk,
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Int,
            TypedOp::ResultNew {
                type_id: 3,
                is_err: false,
            },
            TypedOp::ResultPayload {
                type_id: 0,
                is_err: false,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![TypedOp::Dup, TypedOp::Halt],
        vec![
            TypedOp::Int,
            TypedOp::ResultNew {
                type_id: 0,
                is_err: false,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
    ] {
        assert!(check(&ops, &types, 0, 0, &[], &[], &[], &[]).is_err());
    }
}

#[test]
fn native_collection_typed_verifier_accepts_valid_signatures() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Array(TypeId(0)),
        TypeDesc::Array(TypeId(2)),
    ];
    let cases = [
        vec![
            TypedOp::Str(0),
            TypedOp::NativeCall {
                native_id: native_id::LENGTH,
                argc: 1,
                type_id: 0,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::ArrayNew {
                type_id: 3,
                count: 0,
            },
            TypedOp::NativeCall {
                native_id: native_id::LENGTH,
                argc: 1,
                type_id: 0,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Str(0),
            TypedOp::Int,
            TypedOp::Int,
            TypedOp::NativeCall {
                native_id: native_id::SLICE,
                argc: 3,
                type_id: 2,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::ArrayNew {
                type_id: 3,
                count: 0,
            },
            TypedOp::Int,
            TypedOp::Int,
            TypedOp::NativeCall {
                native_id: native_id::SLICE,
                argc: 3,
                type_id: 3,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::ArrayNew {
                type_id: 4,
                count: 0,
            },
            TypedOp::Str(0),
            TypedOp::NativeCall {
                native_id: native_id::JOIN,
                argc: 2,
                type_id: 2,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Str(0),
            TypedOp::Str(0),
            TypedOp::NativeCall {
                native_id: native_id::SPLIT,
                argc: 2,
                type_id: 4,
            },
            TypedOp::Print,
            TypedOp::Halt,
        ],
    ];
    for ops in cases {
        assert!(check(&ops, &types, 1, 0, &[], &[], &[], &[]).is_ok());
    }
}

#[test]
fn native_collection_typed_verifier_rejects_wrong_signatures() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Array(TypeId(0)),
        TypeDesc::Array(TypeId(2)),
    ];
    let cases = [
        vec![
            TypedOp::Int,
            TypedOp::NativeCall {
                native_id: native_id::LENGTH,
                argc: 1,
                type_id: 0,
            },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Str(0),
            TypedOp::Int,
            TypedOp::Int,
            TypedOp::NativeCall {
                native_id: native_id::SLICE,
                argc: 3,
                type_id: 3,
            },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::ArrayNew {
                type_id: 3,
                count: 0,
            },
            TypedOp::Str(0),
            TypedOp::NativeCall {
                native_id: native_id::JOIN,
                argc: 2,
                type_id: 2,
            },
            TypedOp::Halt,
        ],
        vec![
            TypedOp::Str(0),
            TypedOp::Str(0),
            TypedOp::NativeCall {
                native_id: native_id::SPLIT,
                argc: 2,
                type_id: 3,
            },
            TypedOp::Halt,
        ],
    ];
    for (index, ops) in cases.iter().enumerate() {
        let error = check(ops, &types, 1, 0, &[], &[], &[], &[]);
        assert!(error.is_err(), "case {index} was accepted");
    }
}

#[test]
fn rejects_stack_type_merge_mismatch() {
    // if-style: push int on one branch, bool on other, merge
    let ops = [
        TypedOp::Bool,
        TypedOp::BranchBool(4),
        TypedOp::Int,
        TypedOp::Jump(5),
        TypedOp::Bool,
        TypedOp::Halt,
    ];
    assert!(check(&ops, &scalar_types(), 0, 1, &[TypeId(0)], &[], &[], &[]).is_err());
}

#[test]
fn region_budget_summary_reports_static_stack_and_local_peaks() {
    let ops = [
        TypedOp::Int,
        TypedOp::Int,
        TypedOp::Add,
        TypedOp::Store(0),
        TypedOp::Halt,
        TypedOp::Int,
        TypedOp::Return,
    ];
    let functions = [FunctionInfo {
        id: 0,
        entry: 5,
        end: 7,
        params: 0,
        locals: 1,
    }];
    let signatures = [FunctionTypeInfo {
        params: Vec::new(),
        result: TypeId(0),
        locals: vec![TypeId(0)],
        param_owns: Vec::new(),
        result_own: false,
        local_owns: vec![false],
        value_type: TypeId(0),
        is_closure: false,
        captures: Vec::new(),
    }];
    let summaries = verify_with_summary(VerifyInput {
        ops: &ops,
        types: &scalar_types(),
        constant_count: 0,
        local_count: 1,
        root_locals: &[],
        local_types: &[TypeId(0)],
        local_owns: &[false],
        functions: &functions,
        signatures: &signatures,
        records: &[],
        mutation_paths: &[],
    })
    .unwrap();
    assert_eq!(
        summaries,
        vec![
            RegionBudgetSummary {
                max_stack_slots: 2,
                max_scope_depth: 0,
                root_local_slots: 1,
                max_active_slots: 3,
            },
            RegionBudgetSummary {
                max_stack_slots: 1,
                max_scope_depth: 0,
                root_local_slots: 1,
                max_active_slots: 2,
            },
        ]
    );
}

#[test]
fn native_call_signature_table_rejects_int_as_length() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Array(TypeId(0)),
        TypeDesc::Array(TypeId(2)),
    ];
    // Int is TypeId(0), which is neither String nor [Int].
    let ops = vec![
        TypedOp::Int,
        TypedOp::NativeCall {
            native_id: crate::vm::native::native_id::LENGTH,
            argc: 1,
            type_id: 0,
        },
        TypedOp::Halt,
    ];
    let error = check(&ops, &types, 1, 0, &[], &[], &[], &[]).unwrap_err();
    assert_eq!(error.message, "native argument type mismatch");
}
