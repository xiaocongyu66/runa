use super::*;

fn scalar_types() -> Vec<TypeDesc> {
    vec![TypeDesc::Int, TypeDesc::Bool, TypeDesc::String]
}

fn check_v6(
    ops: &[TypedOp],
    local_types: &[TypeId],
    local_owns: &[bool],
    functions: &[FunctionInfo],
    signatures: &[FunctionTypeInfo],
) -> Result<(), Error> {
    verify(VerifyInput {
        ops,
        types: &scalar_types(),
        constant_count: 0,
        local_count: local_types.len(),
        root_locals: &[],
        local_types,
        local_owns,
        functions,
        signatures,
        records: &[],
        mutation_paths: &[],
    })
}

#[test]
fn own_operations_require_well_formed_ownership_metadata() {
    let ops = [TypedOp::Int, TypedOp::OwnNew { type_id: 0 }, TypedOp::Halt];
    assert!(check_v6(&ops, &[], &[], &[], &[]).is_err()); // owned main result
    let mut without_own = ops;
    without_own[2] = TypedOp::Pop;
    assert!(
        verify(VerifyInput {
            ops: &without_own,
            types: &scalar_types(),
            constant_count: 0,
            local_count: 0,
            root_locals: &[],
            local_types: &[],
            local_owns: &[],
            functions: &[],
            signatures: &[],
            records: &[],
            mutation_paths: &[],
        })
        .is_err()
    );
    assert!(
        check_v6(
            &[TypedOp::OwnMove(0), TypedOp::Halt],
            &[TypeId(0)],
            &[],
            &[],
            &[]
        )
        .is_err()
    );
    assert!(
        check_v6(
            &[TypedOp::Int, TypedOp::Store(0), TypedOp::Halt],
            &[TypeId(0)],
            &[true],
            &[],
            &[],
        )
        .is_err()
    );
}

#[test]
fn v6_verifier_rejects_malformed_ownership_metadata_lengths() {
    let function = [FunctionInfo {
        id: 0,
        entry: 1,
        end: 2,
        params: 0,
        locals: 0,
    }];
    let signature = [FunctionTypeInfo {
        params: Vec::new(),
        result: TypeId(0),
        locals: Vec::new(),
        param_owns: vec![false],
        result_own: false,
        local_owns: Vec::new(),
        value_type: TypeId(0),
        is_closure: false,
        captures: Vec::new(),
    }];
    assert!(
        check_v6(
            &[TypedOp::Halt, TypedOp::Int, TypedOp::Return],
            &[],
            &[],
            &function,
            &signature
        )
        .is_err()
    );
}
