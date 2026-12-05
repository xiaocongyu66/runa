use super::MutationStep;
use super::aggregate::{MutationContext, TypeLayout, apply_mutation, clone_value, values_equal};
use super::value::{
    INLINE_STRING_BYTES, INLINE_STRING_TAG, MAX_AGGREGATE_DEPTH, StringPool, Value, inline_string,
};
use crate::Position;
use crate::arena::{Arena, Handle};
use crate::semantic::{TypeDesc, TypeId};

const POSITION: Position = Position { line: 1, column: 1 };

#[test]
fn mutation_clones_root_before_publishing_new_handle() {
    let types = vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))];
    let mut arena = Arena::new(96);
    let mut strings = StringPool::new(&[], 1024);
    let mut stage = arena.preflight(&[2]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(1), Value::Int(2)]).unwrap();
    let old_handle = arena.commit(stage).unwrap()[0];
    let root = Value::Obj {
        handle: old_handle,
        type_id: TypeId(1),
    };

    let new_root = apply_mutation(
        root,
        &[MutationStep::Index],
        &[1],
        Value::Int(9),
        MutationContext {
            layout: TypeLayout {
                types: &types,
                records: &[],
            },
            arena: &mut arena,
            strings: &mut strings,
            position: POSITION,
        },
    )
    .unwrap();
    let Value::Obj {
        handle: new_handle, ..
    } = new_root
    else {
        panic!("mutation root must remain an object");
    };

    assert_ne!(new_handle, old_handle);
    assert_eq!(arena.len(), 2);
    assert_eq!(arena.used_bytes(), 96);
    assert_eq!(
        arena.get(old_handle).unwrap(),
        &[Value::Int(1), Value::Int(2)]
    );
    assert_eq!(
        arena.get(new_handle).unwrap(),
        &[Value::Int(1), Value::Int(9)]
    );
}

#[test]
fn mutation_quota_failure_preserves_arena_and_root() {
    let types = vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))];
    let mut arena = Arena::new(48);
    let mut strings = StringPool::new(&[], 1024);
    let mut stage = arena.preflight(&[2]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(1), Value::Int(2)]).unwrap();
    let handle = arena.commit(stage).unwrap()[0];
    let root = Value::Obj {
        handle,
        type_id: TypeId(1),
    };

    let error = apply_mutation(
        root,
        &[MutationStep::Index],
        &[1],
        Value::Int(9),
        MutationContext {
            layout: TypeLayout {
                types: &types,
                records: &[],
            },
            arena: &mut arena,
            strings: &mut strings,
            position: POSITION,
        },
    )
    .unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Resource);
    assert_eq!(arena.len(), 1);
    assert_eq!(arena.used_bytes(), 48);
    assert_eq!(arena.get(handle).unwrap(), &[Value::Int(1), Value::Int(2)]);
    assert_eq!(
        root,
        Value::Obj {
            handle,
            type_id: TypeId(1)
        }
    );
}

#[test]
fn mutation_path_failure_preserves_arena_and_root() {
    let types = vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))];
    let mut arena = Arena::new(96);
    let mut strings = StringPool::new(&[], 1024);
    let mut stage = arena.preflight(&[2]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(1), Value::Int(2)]).unwrap();
    let handle = arena.commit(stage).unwrap()[0];
    let root = Value::Obj {
        handle,
        type_id: TypeId(1),
    };

    let error = apply_mutation(
        root,
        &[MutationStep::Index],
        &[5],
        Value::Int(9),
        MutationContext {
            layout: TypeLayout {
                types: &types,
                records: &[],
            },
            arena: &mut arena,
            strings: &mut strings,
            position: POSITION,
        },
    )
    .unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Runtime);
    assert_eq!(arena.len(), 1);
    assert_eq!(arena.used_bytes(), 48);
    assert_eq!(arena.get(handle).unwrap(), &[Value::Int(1), Value::Int(2)]);
}

#[test]
fn mutation_copies_aggregate_replacement_into_the_new_graph() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Array(TypeId(0)),
        TypeDesc::Array(TypeId(1)),
    ];
    let mut arena = Arena::new(160);
    let mut strings = StringPool::new(&[], 1024);
    let mut stage = arena.preflight(&[1, 1]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(7)]).unwrap();
    Arena::stage_object(
        &mut stage,
        vec![Value::Obj {
            handle: Handle::from_index(0),
            type_id: TypeId(1),
        }],
    )
    .unwrap();
    let handles = arena.commit(stage).unwrap();
    let source = Value::Obj {
        handle: handles[0],
        type_id: TypeId(1),
    };
    let root = Value::Obj {
        handle: handles[1],
        type_id: TypeId(2),
    };

    let new_root = apply_mutation(
        root,
        &[MutationStep::Index],
        &[0],
        source,
        MutationContext {
            layout: TypeLayout {
                types: &types,
                records: &[],
            },
            arena: &mut arena,
            strings: &mut strings,
            position: POSITION,
        },
    )
    .unwrap();
    let Value::Obj {
        handle: new_handle, ..
    } = new_root
    else {
        panic!("mutation root must remain an object");
    };
    let Value::Obj {
        handle: new_child, ..
    } = arena.get(new_handle).unwrap()[0]
    else {
        panic!("array child must remain an object");
    };

    assert_ne!(new_handle, handles[1]);
    assert_ne!(new_child, handles[0]);
    assert_eq!(arena.len(), 5);
    assert_eq!(arena.used_bytes(), 160);
    assert_eq!(arena.get(handles[0]).unwrap(), &[Value::Int(7)]);
    assert_eq!(arena.get(new_child).unwrap(), &[Value::Int(7)]);
}

fn equality_program() -> crate::Program {
    crate::Program {
        features: crate::bytecode::features::SUPPORTED,
        code: Vec::new(),
        positions: Vec::new(),
        constants: Vec::new(),
        locals: 0,
        functions: Vec::new(),
        types: vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))],
        records: Vec::new(),
        function_types: Vec::new(),
        local_types: Vec::new(),
        local_owns: Vec::new(),
        entry_function: None,
        mutation_paths: Vec::new(),
        region_budgets: Vec::new(),
    }
}

fn commit_test_array(arena: &mut Arena<Value>, fields: Vec<Value>) -> Handle {
    let mut stage = arena.preflight(&[fields.len()]).unwrap();
    Arena::stage_object(&mut stage, fields).unwrap();
    arena.commit(stage).unwrap()[0]
}

fn test_array(handle: Handle) -> Value {
    Value::Obj {
        handle,
        type_id: TypeId(1),
    }
}

#[test]
fn clone_preflight_rejects_expanding_dag_before_staging() {
    let mut arena = Arena::new(1024 * 1024);
    let mut strings = StringPool::new(&[], 1024);
    let mut root = Value::Int(0);
    for _ in 0..22 {
        let handle = commit_test_array(&mut arena, vec![root, root]);
        root = test_array(handle);
    }
    let original_len = arena.len();
    let original_bytes = arena.used_bytes();

    let error = clone_value(root, &mut arena, &mut strings, POSITION).unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Resource);
    assert_eq!(arena.len(), original_len);
    assert_eq!(arena.used_bytes(), original_bytes);
}

#[test]
fn deep_eq_depth_limit_rejects_excessive_nesting() {
    let mut arena = Arena::new(1024 * 1024);
    let mut left = Value::Int(0);
    let mut right = Value::Int(0);
    for _ in 0..(MAX_AGGREGATE_DEPTH + 2) {
        let handle = commit_test_array(&mut arena, vec![left]);
        left = test_array(handle);
        let handle = commit_test_array(&mut arena, vec![right]);
        right = test_array(handle);
    }
    let strings = StringPool::new(&[], 0);

    let error =
        values_equal(left, right, &strings, &arena, &equality_program(), POSITION).unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Resource);
    assert!(error.message.contains("nesting limit"));
}

#[test]
fn deep_eq_memoizes_shared_dags() {
    let mut arena = Arena::new(1024 * 1024);
    let mut left = Value::Int(7);
    let mut right = Value::Int(7);
    for _ in 0..64 {
        let handle = commit_test_array(&mut arena, vec![left, left]);
        left = test_array(handle);
        let handle = commit_test_array(&mut arena, vec![right, right]);
        right = test_array(handle);
    }
    let strings = StringPool::new(&[], 0);

    assert!(values_equal(left, right, &strings, &arena, &equality_program(), POSITION).unwrap());
    let mut different = Value::Int(8);
    for _ in 0..64 {
        let handle = commit_test_array(&mut arena, vec![different, different]);
        different = test_array(handle);
    }
    assert!(
        !values_equal(
            left,
            different,
            &strings,
            &arena,
            &equality_program(),
            POSITION
        )
        .unwrap()
    );
}

#[test]
fn deep_eq_rejects_cycles() {
    let mut arena = Arena::new(64);
    let handle = commit_test_array(
        &mut arena,
        vec![Value::Obj {
            handle: Handle::from_index(0),
            type_id: TypeId(1),
        }],
    );
    let root = test_array(handle);
    let strings = StringPool::new(&[], 0);

    let error =
        values_equal(root, root, &strings, &arena, &equality_program(), POSITION).unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Runtime);
    assert!(error.message.contains("cyclic"));
}

#[test]
fn value_slots_remain_sixteen_bytes() {
    assert_eq!(std::mem::size_of::<Value>(), 16);
}

#[test]
fn short_strings_use_inline_storage_without_runtime_quota() {
    let value = "a".repeat(INLINE_STRING_BYTES);
    let encoded = inline_string(&value).unwrap();
    assert_ne!(encoded & INLINE_STRING_TAG, 0);

    let mut pool = StringPool::new(&[], 0);
    let index = pool.push(value.clone(), POSITION).unwrap();
    assert_eq!(pool.used_bytes, 0);
    assert_eq!(pool.with_string(index, |text| text.to_owned()), Some(value));

    let long = "a".repeat(INLINE_STRING_BYTES + 1);
    assert!(inline_string(&long).is_none());
    assert_eq!(
        pool.push(long, POSITION).unwrap_err().kind(),
        crate::ErrorKind::Resource
    );
}
