use runa::{ErrorKind, compile, compile_legacy, run_with_limits};

#[test]
fn v8_loop_scopes_reclaim_array_quota() {
    let program =
        compile("var i = 0\nwhile i < 10_000 {\n    let values = [1, 2, 3, 4]\n    i = i + 1\n}")
            .unwrap();
    run_with_limits(&program, &mut Vec::new(), 200_000, 100, 80).unwrap();
}

#[test]
fn legacy_loops_keep_append_only_array_quota() {
    let program = compile_legacy(
        "var i = 0\nwhile i < 10 {\n    let values = [1, 2, 3, 4]\n    i = i + 1\n}",
    )
    .unwrap();
    let error = run_with_limits(&program, &mut Vec::new(), 100, 100, 64).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
}

#[test]
fn v8_loop_scopes_reclaim_runtime_string_quota() {
    let program = compile(
        "var i = 0\nwhile i < 1_000 {\n    let part = slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20)\n    i = i + 1\n}",
    )
    .unwrap();
    run_with_limits(&program, &mut Vec::new(), 100_000, 100, 36).unwrap();
}

#[test]
fn assignment_transfers_an_inner_aggregate_to_its_root_local() {
    let program =
        compile("var values = [0]\nif true { values = [1, 2, 3] }\nprint(values)").unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 100, 100, 160).unwrap();
    assert_eq!(output, b"[1, 2, 3]\n");
}

#[test]
fn assignment_from_inner_scope_targets_the_declaring_scope() {
    let program = compile(
        "if true {\n    var values = [0]\n    if true { values = [1, 2, 3] }\n    print(values)\n}",
    )
    .unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 100, 100, 160).unwrap();
    assert_eq!(output, b"[1, 2, 3]\n");
}

#[test]
fn repeated_inner_assignment_reclaims_outer_scope_aggregates() {
    let program = compile(
        "var i = 0\nwhile i < 1_000 {\n    if true {\n        var values = [0]\n        if true { values = [1, 2, 3, 4] }\n        if values[0] != 1 { print(0) }\n    }\n    i = i + 1\n}",
    )
    .unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 200_000, 100, 192).unwrap();
    assert!(output.is_empty());
}

#[test]
fn nested_scope_declarations_do_not_extend_enclosing_scope_allocations() {
    for (call, value, middle) in [
        ("f(20)", "[1, 2, 3, 4]", ""),
        ("g(20)", "[1, 2, 3, 4]", ""),
        ("f(20)", "slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20)", ""),
        ("g(20)", "slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20)", ""),
        ("f(20)", "[1, 2, 3, 4]", "if true { let b = 2 }"),
        ("g(20)", "[1, 2, 3, 4]", "if true { let b = 2 }"),
        (
            "f(20)",
            "slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20)",
            "if true { let b = 2 }",
        ),
        (
            "g(20)",
            "slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20)",
            "if true { let b = 2 }",
        ),
    ] {
        let source = format!(
            "fn f(n: Int) -> Int {{\nvar i = 0\nwhile i < n {{\nlet a = 1\n{middle}\nlet c = {value}\ni = i + 1\n}}\nreturn i\n}}\nlet g = f\nprint({call})",
            middle = middle,
        );
        let program = compile(&source).unwrap();
        let mut output = Vec::new();
        run_with_limits(&program, &mut output, 10_000, 100, 160).unwrap();
        assert_eq!(output, b"20\n");
    }
}

#[test]
fn return_transfers_an_aggregate_out_of_nested_scopes() {
    let program = compile(
        "fn make() -> [Int] {\n    if true { return [1, 2, 3] }\n    return []\n}\nprint(make())",
    )
    .unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 100, 100, 64).unwrap();
    assert_eq!(output, b"[1, 2, 3]\n");
}

#[test]
fn reference_payloads_reclaim_arena_quota_when_dropped() {
    let program = compile(
        "var i = 0\nwhile i < 1_000 {\n    let value = ref([1, 2, 3])\n    drop(value)\n    i = i + 1\n}",
    )
    .unwrap();
    run_with_limits(&program, &mut Vec::new(), 100_000, 100, 64).unwrap();
}

#[test]
fn escaped_closure_keeps_its_captured_aggregate_alive() {
    let program = compile(
        "fn make() -> fn() -> Int {\n    let value = [7]\n    return fn() -> Int { return value[0] }\n}\nlet f = make()\nprint(f())",
    )
    .unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 1_000, 100, 256).unwrap();
    assert_eq!(output, b"7\n");
}

#[test]
fn runtime_string_copies_do_not_alias_scope_lifetimes() {
    let program = compile(
        "var original = slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20)\nif true {\n    let copy = original\n    print(copy)\n}\nprint(original)",
    )
    .unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 100, 100, 108).unwrap();
    assert_eq!(output, b"abcdefghijklmnopqrst\nabcdefghijklmnopqrst\n");
}

#[test]
fn mutation_of_a_root_aggregate_inside_a_scope_remains_valid() {
    let program =
        compile("var values = [1, 2, 3]\nif true { values[0] = 9 }\nprint(values)").unwrap();
    let mut output = Vec::new();
    run_with_limits(&program, &mut output, 100, 100, 192).unwrap();
    assert_eq!(output, b"[9, 2, 3]\n");
}
