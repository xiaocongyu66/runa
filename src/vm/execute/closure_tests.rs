use super::super::super::cleanup::clone_value_owned;
use super::*;
use crate::{CaptureMetadata, FunctionInfo};

const POSITION: Position = Position { line: 1, column: 1 };

fn signature(
    params: Vec<TypeId>,
    result: TypeId,
    locals: Vec<TypeId>,
    local_owns: Vec<bool>,
    value_type: TypeId,
    is_closure: bool,
    captures: Vec<CaptureMetadata>,
) -> FunctionTypeInfo {
    FunctionTypeInfo {
        param_owns: vec![false; params.len()],
        params,
        result,
        locals,
        result_own: false,
        local_owns,
        value_type,
        is_closure,
        captures,
    }
}

fn program(
    code: Vec<Instruction>,
    locals: usize,
    functions: Vec<FunctionInfo>,
    types: Vec<TypeDesc>,
    function_types: Vec<FunctionTypeInfo>,
) -> Program {
    let mut bare_code = Vec::with_capacity(code.len());
    let mut positions = Vec::with_capacity(code.len());
    for instruction in code {
        let (instruction, position) = crate::vm::split_instruction(instruction);
        bare_code.push(instruction);
        positions.push(position);
    }
    Program {
        features: crate::bytecode::features::SUPPORTED,
        code: bare_code,
        positions,
        constants: Vec::new(),
        locals,
        functions,
        types,
        records: Vec::new(),
        function_types,
        local_types: vec![TypeId(0); locals],
        local_owns: vec![false; locals],
        entry_function: None,
        mutation_paths: Vec::new(),
        region_budgets: Vec::new(),
    }
}

fn run(program: &Program) -> String {
    let mut output = Vec::new();
    super::super::super::run_with_own_limit(
        program,
        &mut output,
        10_000,
        10_000,
        1024 * 1024,
        1024 * 1024,
        1024 * 1024,
    )
    .unwrap();
    String::from_utf8(output).unwrap()
}

fn closure_program(capture_type: TypeId, owned: bool) -> Program {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Ref(TypeId(0)),
        TypeDesc::Fn {
            params: Vec::new(),
            result: TypeId(0),
        },
    ];
    let function_types = vec![signature(
        Vec::new(),
        TypeId(0),
        vec![capture_type],
        vec![owned],
        TypeId(2),
        true,
        vec![CaptureMetadata {
            ty: capture_type,
            own: owned,
            slot: 0,
        }],
    )];
    program(Vec::new(), 0, Vec::new(), types, function_types)
}

#[test]
fn function_ref_and_indirect_call_use_the_frozen_stack_order() {
    let main = vec![
        Instruction::FunctionRef(0, POSITION),
        Instruction::CallIndirect(3, 0, POSITION),
        Instruction::Print(POSITION),
        Instruction::Halt,
    ];
    let mut code = main.clone();
    let entry = code.len();
    code.extend([Instruction::Int(42), Instruction::Return]);
    let program = program(
        code,
        0,
        vec![FunctionInfo {
            id: 0,
            entry,
            end: entry + 2,
            params: 0,
            locals: 0,
        }],
        vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Fn {
                params: Vec::new(),
                result: TypeId(0),
            },
        ],
        vec![signature(
            Vec::new(),
            TypeId(0),
            Vec::new(),
            Vec::new(),
            TypeId(3),
            false,
            Vec::new(),
        )],
    );

    assert_eq!(run(&program), "42\n");
}

#[test]
fn borrowed_closure_capture_is_copied_into_the_callee_frame() {
    let main = vec![
        Instruction::Int(5),
        Instruction::MakeClosure(0, 1, false, POSITION),
        Instruction::Int(7),
        Instruction::CallIndirect(3, 1, POSITION),
        Instruction::Print(POSITION),
        Instruction::Halt,
    ];
    let mut code = main.clone();
    let entry = code.len();
    code.extend([
        Instruction::Load(1),
        Instruction::Load(0),
        Instruction::Add(POSITION),
        Instruction::Return,
    ]);
    let program = program(
        code,
        0,
        vec![FunctionInfo {
            id: 0,
            entry,
            end: entry + 4,
            params: 1,
            locals: 2,
        }],
        vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Fn {
                params: vec![TypeId(0)],
                result: TypeId(0),
            },
        ],
        vec![signature(
            vec![TypeId(0)],
            TypeId(0),
            vec![TypeId(0), TypeId(0)],
            vec![false, false],
            TypeId(3),
            true,
            vec![CaptureMetadata {
                ty: TypeId(0),
                own: false,
                slot: 1,
            }],
        )],
    );

    assert_eq!(run(&program), "12\n");
}

#[test]
fn owned_closure_call_consumes_the_environment_and_moves_its_capture() {
    let main = vec![
        Instruction::Int(5),
        Instruction::ArrayNew(3, 1, POSITION),
        Instruction::OwnNew(3, POSITION),
        Instruction::MakeClosure(0, 1, true, POSITION),
        Instruction::Int(7),
        Instruction::CallIndirect(4, 1, POSITION),
        Instruction::Print(POSITION),
        Instruction::Halt,
    ];
    let mut code = main.clone();
    let entry = code.len();
    code.extend([
        Instruction::Int(0),
        Instruction::OwnIndex(1, POSITION),
        Instruction::Load(0),
        Instruction::Add(POSITION),
        Instruction::Return,
    ]);
    let program = program(
        code,
        0,
        vec![FunctionInfo {
            id: 0,
            entry,
            end: entry + 5,
            params: 1,
            locals: 2,
        }],
        vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Array(TypeId(0)),
            TypeDesc::Fn {
                params: vec![TypeId(0)],
                result: TypeId(0),
            },
        ],
        vec![signature(
            vec![TypeId(0)],
            TypeId(0),
            vec![TypeId(0), TypeId(3)],
            vec![false, true],
            TypeId(4),
            true,
            vec![CaptureMetadata {
                ty: TypeId(3),
                own: true,
                slot: 1,
            }],
        )],
    );

    assert_eq!(run(&program), "12\n");
}

#[test]
fn closure_drop_in_a_callee_frame_releases_the_captured_ref() {
    let main = vec![
        Instruction::Int(1),
        Instruction::RefNew(3, POSITION),
        Instruction::Store(0),
        Instruction::Load(0),
        Instruction::WeakDowngrade(4, POSITION),
        Instruction::Store(2),
        Instruction::Load(0),
        Instruction::MakeClosure(0, 1, false, POSITION),
        Instruction::Store(1),
        Instruction::Load(1),
        Instruction::Call(1, 1, POSITION),
        Instruction::Pop(POSITION),
        Instruction::DropSlot(1, POSITION),
        Instruction::DropSlot(0, POSITION),
        Instruction::Load(2),
        Instruction::WeakUpgrade(5, POSITION),
        Instruction::OptionIsSome(POSITION),
        Instruction::Print(POSITION),
        Instruction::Halt,
    ];
    let mut code = main.clone();
    let closure_entry = code.len();
    code.extend([Instruction::Int(0), Instruction::Return]);
    let helper_entry = code.len();
    code.extend([
        Instruction::DropSlot(0, POSITION),
        Instruction::Int(0),
        Instruction::Return,
    ]);
    let program = program(
        code,
        3,
        vec![
            FunctionInfo {
                id: 0,
                entry: closure_entry,
                end: closure_entry + 2,
                params: 0,
                locals: 1,
            },
            FunctionInfo {
                id: 1,
                entry: helper_entry,
                end: helper_entry + 3,
                params: 1,
                locals: 1,
            },
        ],
        vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Ref(TypeId(0)),
            TypeDesc::WeakRef(TypeId(0)),
            TypeDesc::Option(TypeId(3)),
            TypeDesc::Fn {
                params: Vec::new(),
                result: TypeId(0),
            },
            TypeDesc::Fn {
                params: vec![TypeId(6)],
                result: TypeId(0),
            },
        ],
        vec![
            signature(
                Vec::new(),
                TypeId(0),
                vec![TypeId(3)],
                vec![false],
                TypeId(6),
                true,
                vec![CaptureMetadata {
                    ty: TypeId(3),
                    own: false,
                    slot: 0,
                }],
            ),
            signature(
                vec![TypeId(6)],
                TypeId(0),
                vec![TypeId(6)],
                vec![false],
                TypeId(7),
                false,
                Vec::new(),
            ),
        ],
    );

    assert_eq!(run(&program), "false\n");
}

#[test]
fn borrowed_closure_clone_isolated_snapshot_and_ref_counts() {
    let program = closure_program(TypeId(1), false);
    let mut arena = Arena::new(4096);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let mut own = OwnHeap::new(1024);
    let leaf = rc.alloc(Value::Int(11), TypeId(0)).unwrap();
    rc.clone_ref(leaf).unwrap();
    let mut stack = vec![Value::Ref(leaf.bits())];
    let mut locals = [];

    handle(
        Instruction::MakeClosure(0, 1, false, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap();
    let closure = stack.pop().unwrap();
    assert_eq!(rc.release_ref(leaf).unwrap(), None);

    let cloned = clone_value_owned(closure, &mut arena, &mut strings, &mut rc, POSITION).unwrap();
    let (
        Value::Obj {
            handle: original, ..
        },
        Value::Obj { handle: copied, .. },
    ) = (closure, cloned)
    else {
        panic!("closure values must be arena objects");
    };
    assert_ne!(original, copied);
    assert_eq!(arena.get(original).unwrap()[0], Value::Int(0));
    assert_eq!(arena.get(copied).unwrap()[0], Value::Int(0));

    release_value(
        closure,
        &mut arena,
        &mut strings,
        &mut rc,
        &mut own,
        POSITION,
    )
    .unwrap();
    assert!(rc.is_live(leaf));
    release_value(
        cloned,
        &mut arena,
        &mut strings,
        &mut rc,
        &mut own,
        POSITION,
    )
    .unwrap();
    assert!(!rc.is_live(leaf));
    assert_eq!(rc.used_bytes(), 0);
}

#[test]
fn borrowed_closure_snapshot_does_not_follow_external_mutation() {
    let types = vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))];
    let mut function_types = vec![signature(
        Vec::new(),
        TypeId(0),
        vec![TypeId(1)],
        vec![false],
        TypeId(2),
        true,
        vec![CaptureMetadata {
            ty: TypeId(1),
            own: false,
            slot: 0,
        }],
    )];
    let mut all_types = types;
    all_types.push(TypeDesc::Fn {
        params: Vec::new(),
        result: TypeId(0),
    });
    function_types[0].value_type = TypeId(2);
    let program = program(Vec::new(), 0, Vec::new(), all_types, function_types);
    let mut arena = Arena::new(4096);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let mut own = OwnHeap::new(1024);
    let mut stage = arena.preflight(&[1]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(1)]).unwrap();
    let source_handle = arena.commit(stage).unwrap()[0];
    let source = Value::Obj {
        handle: source_handle,
        type_id: TypeId(1),
    };
    let mut stack = vec![source];
    let mut locals = [];

    handle(
        Instruction::MakeClosure(0, 1, false, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap();
    let closure = stack.pop().unwrap();
    let changed = super::super::super::aggregate::apply_mutation(
        source,
        &[super::super::super::MutationStep::Index],
        &[0],
        Value::Int(9),
        super::super::super::aggregate::MutationContext {
            layout: super::super::super::aggregate::TypeLayout {
                types: &program.types,
                records: &program.records,
            },
            arena: &mut arena,
            strings: &mut strings,
            position: POSITION,
        },
    )
    .unwrap();
    assert_ne!(changed, source);

    let Value::Obj {
        handle: closure_handle,
        ..
    } = closure
    else {
        panic!("expected closure object");
    };
    let Value::Obj {
        handle: captured, ..
    } = arena.get(closure_handle).unwrap()[1]
    else {
        panic!("expected captured array");
    };
    assert_eq!(captured, source_handle);
    assert_eq!(arena.get(captured).unwrap(), &[Value::Int(1)]);
    assert_eq!(arena.get(source_handle).unwrap(), &[Value::Int(1)]);
    release_value(
        closure,
        &mut arena,
        &mut strings,
        &mut rc,
        &mut own,
        POSITION,
    )
    .unwrap();
}

#[test]
fn owned_closure_clone_is_explicit_and_call_consumes_only_one_copy() {
    let types = vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))];
    let mut all_types = types;
    all_types.push(TypeDesc::Fn {
        params: vec![TypeId(0)],
        result: TypeId(0),
    });
    let program = program(
        Vec::new(),
        0,
        vec![FunctionInfo {
            id: 0,
            entry: 0,
            end: 0,
            params: 1,
            locals: 2,
        }],
        all_types,
        vec![signature(
            vec![TypeId(0)],
            TypeId(0),
            vec![TypeId(0), TypeId(1)],
            vec![false, true],
            TypeId(2),
            true,
            vec![CaptureMetadata {
                ty: TypeId(1),
                own: true,
                slot: 1,
            }],
        )],
    );
    let mut arena = Arena::new(4096);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let mut own = OwnHeap::new(4096);
    let source = own
        .alloc(
            OwnValue::Array {
                type_id: TypeId(1),
                items: vec![OwnValue::Int(5)],
            },
            TypeId(1),
        )
        .unwrap();
    let mut stack = vec![Value::Own(source.bits())];
    let mut locals = [];
    handle(
        Instruction::MakeClosure(0, 1, true, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap();
    let Value::Own(original_bits) = stack.pop().unwrap() else {
        panic!("expected owned closure");
    };
    let original = OwnId::from_bits(original_bits);
    let cloned_value = own.clone_owned_value(original).unwrap();
    let cloned = own.alloc(cloned_value, TypeId(2)).unwrap();

    let mut call_stack = vec![Value::Own(original_bits), Value::Int(7)];
    let prepared = prepare_call(
        Instruction::CallIndirect(2, 1, ()),
        Context {
            stack: &mut call_stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap();
    assert!(call_stack.is_empty());
    assert_eq!(prepared.arguments, vec![Value::Int(7)]);
    assert_eq!(prepared.captures.len(), 1);
    assert!(own.type_id(original).is_err());
    assert!(own.type_id(cloned).is_ok());

    for value in prepared.arguments {
        release_value(value, &mut arena, &mut strings, &mut rc, &mut own, POSITION).unwrap();
    }
    for value in prepared.captures {
        release_value(value, &mut arena, &mut strings, &mut rc, &mut own, POSITION).unwrap();
    }
    assert!(own.used_bytes() > 0);
    release_value(
        Value::Own(cloned.bits()),
        &mut arena,
        &mut strings,
        &mut rc,
        &mut own,
        POSITION,
    )
    .unwrap();
    assert_eq!(own.used_bytes(), 0);
}

#[test]
fn borrowed_make_closure_arena_failure_releases_popped_ref_capture() {
    let program = closure_program(TypeId(1), false);
    let mut arena = Arena::new(0);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let leaf = rc.alloc(Value::Int(1), TypeId(0)).unwrap();
    let mut own = OwnHeap::new(1024);
    let mut stack = vec![Value::Ref(leaf.bits())];
    let mut locals = [];

    let error = handle(
        Instruction::MakeClosure(0, 1, false, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Resource);
    assert!(stack.is_empty());
    assert!(!rc.is_live(leaf));
    assert_eq!(rc.used_bytes(), 0);
    assert_eq!(arena.used_bytes(), 0);
}

#[test]
fn owned_make_closure_quota_failure_releases_nested_ref_leaves() {
    let program = closure_program(TypeId(1), true);
    let mut arena = Arena::new(4096);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let leaf = rc.alloc(Value::Int(1), TypeId(0)).unwrap();
    let mut own = OwnHeap::new(40);
    let source = own.alloc(OwnValue::Ref(leaf.bits()), TypeId(1)).unwrap();
    let mut stack = vec![Value::Own(source.bits())];
    let mut locals = [];

    let error = handle(
        Instruction::MakeClosure(0, 1, true, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap_err();

    assert_eq!(error.kind(), crate::ErrorKind::Resource);
    assert!(stack.is_empty());
    assert!(!rc.is_live(leaf));
    assert_eq!(rc.used_bytes(), 0);
    assert_eq!(own.used_bytes(), 0);
    assert_eq!(arena.used_bytes(), 0);
}

#[test]
fn function_values_print_identity_and_reject_deep_equality() {
    let program = program(
        Vec::new(),
        0,
        Vec::new(),
        vec![
            TypeDesc::Int,
            TypeDesc::Fn {
                params: Vec::new(),
                result: TypeId(0),
            },
        ],
        Vec::new(),
    );
    let arena = Arena::new(1024);
    let strings = StringPool::new(&[], 1024);
    assert_eq!(
        super::super::super::value::format_value(
            Value::Func(9),
            &arena,
            &program,
            &strings,
            POSITION,
        )
        .unwrap(),
        "Fn#9"
    );
    let error = super::super::super::aggregate::values_equal(
        Value::Func(9),
        Value::Func(9),
        &strings,
        &arena,
        &program,
        POSITION,
    )
    .unwrap_err();
    assert_eq!(error.kind(), crate::ErrorKind::Runtime);
    assert!(error.message.contains("function values"));
}

#[test]
fn indirect_call_reports_non_own_value_in_an_own_capture_slot() {
    let program = closure_program(TypeId(1), true);
    let mut arena = Arena::new(1024);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let mut own = OwnHeap::new(1024);
    let mut stage = arena.preflight(&[2]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(0), Value::Int(7)]).unwrap();
    let object_handle = arena.commit(stage).unwrap()[0];
    let mut stack = vec![Value::Obj {
        handle: object_handle,
        type_id: TypeId(2),
    }];
    let mut locals = [];

    let result = prepare_call(
        Instruction::CallIndirect(2, 0, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    );
    let Err(error) = result else {
        panic!("expected a runtime error for a non-own value in an own capture slot");
    };
    assert_eq!(error.kind(), crate::ErrorKind::Runtime);
    assert!(error.message.contains("own capture slot"));
    assert!(stack.is_empty());
}

#[test]
fn indirect_call_ref_capture_is_retained_then_released_exactly_once() {
    let types = vec![
        TypeDesc::Int,
        TypeDesc::Ref(TypeId(0)),
        TypeDesc::Fn {
            params: Vec::new(),
            result: TypeId(0),
        },
    ];
    let function_types = vec![signature(
        Vec::new(),
        TypeId(0),
        vec![TypeId(1)],
        vec![false],
        TypeId(2),
        true,
        vec![CaptureMetadata {
            ty: TypeId(1),
            own: false,
            slot: 0,
        }],
    )];
    let program = program(
        Vec::new(),
        1,
        vec![FunctionInfo {
            id: 0,
            entry: 0,
            end: 0,
            params: 0,
            locals: 1,
        }],
        types,
        function_types,
    );
    let mut arena = Arena::new(1024);
    let mut strings = StringPool::new(&[], 1024);
    let mut rc = RcHeap::new(1024);
    let source = rc.alloc(Value::Int(9), TypeId(0)).unwrap();
    let mut stage = arena.preflight(&[2]).unwrap();
    Arena::stage_object(&mut stage, vec![Value::Int(0), Value::Ref(source.bits())]).unwrap();
    let object_handle = arena.commit(stage).unwrap()[0];
    let mut own = OwnHeap::new(1024);
    let mut stack = vec![Value::Obj {
        handle: object_handle,
        type_id: TypeId(2),
    }];
    let mut locals = [];

    let prepared = prepare_call(
        Instruction::CallIndirect(2, 0, ()),
        Context {
            stack: &mut stack,
            locals: &mut locals,
            arena: &mut arena,
            rc: &mut rc,
            own: &mut own,
            strings: &mut strings,
            program: &program,
            position: POSITION,
            value_slot_limit: 100,
            track_refs: true,
        },
    )
    .unwrap();

    // 调用准备完成时：栈已清空（闭包对象被取走并释放），捕获被 retain 成副本。
    assert!(stack.is_empty());
    assert_eq!(prepared.captures.len(), 1);
    let mut captures = prepared.captures;
    for capture in captures.drain(..) {
        assert!(matches!(capture, Value::Ref(_)));
        release_value(
            capture,
            &mut arena,
            &mut strings,
            &mut rc,
            &mut own,
            POSITION,
        )
        .unwrap();
    }
    // 源 slot 的强引用持有者只有闭包对象本身：调用 retain 出捕获副本后，
    // 释放对象与捕获副本各减一次，最终恰好归零，不存在泄漏或提前回收。
    assert!(!rc.is_live(source));
}
