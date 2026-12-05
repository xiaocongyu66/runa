use runa::{Error, ErrorKind, Program, compile, compile_legacy, run, run_with_own_limit};

fn execute(source: &str) -> Result<String, Error> {
    let program = compile(source)?;
    let mut output = Vec::new();
    run(&program, &mut output, 100_000)?;
    Ok(String::from_utf8(output).expect("language output is UTF-8"))
}

fn assert_type_error(source: &str, message: &str) {
    let error = compile(source).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Type, "{source}: {error}");
    assert!(error.message.contains(message), "{source}: {error}");
}

fn format_major(source: &str) -> u16 {
    let bytes = compile_legacy(source).unwrap().to_bytes().unwrap();
    bytes[4] as u16
}

#[test]
fn own_let_copies_non_owned_values_and_moves_owned_values() {
    assert_eq!(
        execute("var source = [1, 2]\nlet own copied = source\nsource[0] = 9\nprint(source)\nprint(copied[0])")
            .unwrap(),
        "[9, 2]\n1\n"
    );
    assert_eq!(
        execute("let own source = [1, 2]\nlet own moved = source\nprint(moved[1])").unwrap(),
        "2\n"
    );
    assert_type_error(
        "let own source = [1]\nlet own moved = source\nprint(source[0])",
        "moved",
    );
    assert_type_error("let own source = [1]\nlet plain = source", "owned value");
}

#[test]
fn own_clone_is_explicit_and_does_not_move_the_source() {
    assert_eq!(
        execute("let own source = [3, 4]\nlet own copied = source.clone()\nprint(source[0])\nprint(copied[1])")
            .unwrap(),
        "3\n4\n"
    );
    assert_type_error(
        "let own source = [3]\nlet plain = source.clone()",
        "owned value",
    );
    assert_type_error(
        "let plain = [3]\nlet own copied = plain.clone()",
        "owned receiver",
    );
}

#[test]
fn own_parameters_and_results_transfer_precisely() {
    assert_eq!(
        execute("fn first(own values: [Int]) -> Int { return values[0] }\nlet own source = [7]\nprint(first(source))")
            .unwrap(),
        "7\n"
    );
    assert_eq!(
        execute("fn make(own values: [Int]) -> own [Int] { return values }\nlet own source = [1, 2]\nlet own result = make(source)\nprint(result[1])")
            .unwrap(),
        "2\n"
    );
    assert_eq!(
        execute(
            "fn take(own value: Int) -> Int { return 0 }\nlet own source = 5\nprint(take(source))"
        )
        .unwrap(),
        "0\n"
    );
    assert_type_error(
        "fn take(own value: Int) -> Int { return 0 }\nprint(take(1))",
        "expected an owned value",
    );
    assert_type_error(
        "fn take(value: Int) -> Int { return value }\nlet own source = 1\nprint(take(source))",
        "owned value",
    );
    assert_type_error(
        "fn make() -> own Int { return 1 }",
        "expected an owned value",
    );
    assert_type_error(
        "fn make() -> own Int { let own value = 1\nreturn value }\nlet plain = make()",
        "owned value",
    );
    assert_type_error(
        "fn make(own value: [Int]) -> own [Int] { return value }\nlet own source = [1]\nlet own result = make(source)\nprint(source[0])",
        "moved",
    );
}

#[test]
fn ref_consumes_an_owned_value() {
    assert_eq!(
        execute("let own source = [8, 9]\nlet cell = ref(source)\nmatch cell.get() {\nOk(values) { print(values[0]) }\nErr(message) { print(message) }\n}")
            .unwrap(),
        "8\n"
    );
    assert_type_error(
        "let own source = [8]\nlet cell = ref(source)\nprint(source[0])",
        "moved",
    );
    assert_eq!(
        execute("let cell = ref([8])\nprint(cell.get())").unwrap(),
        "Ok([8])\n"
    );
}

#[test]
fn ref_set_consumes_own_and_get_returns_an_independent_value() {
    assert_eq!(
        execute("var target = ref([1])\nlet own source = [2, 3]\ntarget.set(source)\nmatch target.get() {\nOk(values) {\nvar copy = values\ncopy[0] = 9\nprint(copy)\nprint(values)\n}\nErr(message) { print(message) }\n}\nmatch target.get() {\nOk(values) { print(values) }\nErr(message) { print(message) }\n}")
            .unwrap(),
        "[9, 3]\n[2, 3]\n[2, 3]\n"
    );
    assert_type_error(
        "var target = ref([0])\nlet own source = [1]\ntarget.set(source)\ndrop(source)",
        "moved",
    );
}

#[test]
fn ref_set_releases_the_previous_rc_payload() {
    assert_eq!(
        execute("var target: Ref<Ref<Int>> = ref(ref(1))\nvar weak = ref(0).downgrade()\nmatch target.get() {\nOk(old) { weak = old.downgrade() }\nErr(message) { print(message) }\n}\nlet own replacement = ref(2)\ntarget.set(replacement)\nmatch weak.upgrade() {\nSome(current) { print(\"live\") }\nNone { print(\"dead\") }\n}\nmatch target.get() {\nOk(current) { print(current.get()) }\nErr(message) { print(message) }\n}")
            .unwrap(),
        "dead\nOk(2)\n"
    );
}

#[test]
fn conditional_drop_of_own_merges_as_dropped_without_branch_pollution() {
    assert_type_error(
        "let own source = [1]\nif true { drop(source) }\nprint(source[0])",
        "dropped",
    );
    assert_type_error(
        "let own source = [1]\nif false { } else { drop(source) }\nprint(source[0])",
        "dropped",
    );
    assert_eq!(
        execute("let own source = [1]\nif true { drop(source) } else { let own copy = source }\nprint(9)")
            .unwrap(),
        "9\n"
    );
}

#[test]
fn own_index_and_field_projections_do_not_move() {
    let source = "type Point = { x: Int, y: Int }\nlet own point = Point { x: 2, y: 3 }\nprint(point.x)\nprint(point.y)\nlet own values = [4, 5]\nprint(values[0])\nprint(values[1])";
    assert_eq!(execute(source).unwrap(), "2\n3\n4\n5\n");
}

#[test]
fn cloned_owned_arguments_leave_the_source_usable() {
    assert_eq!(
        execute("fn first(own values: [Int]) -> Int { return values[0] }\nlet own source = [6]\nprint(first(source.clone()))\nprint(source[0])")
            .unwrap(),
        "6\n6\n"
    );
}

#[test]
fn branches_use_isolated_move_states_and_merge_conservatively() {
    assert_eq!(
        execute("let own source = [1]\nif true { let own left = source } else { let own right = source }\nprint(9)")
            .unwrap(),
        "9\n"
    );
    assert_type_error(
        "let own source = [1]\nif true { let own moved = source }\nprint(source[0])",
        "moved",
    );
    assert_type_error(
        "let own source = [1]\nif false { } else { let own moved = source }\nprint(source[0])",
        "moved",
    );
    assert_type_error(
        "let own source = [1]\nlet value: Result<Int, String> = Ok(0)\nmatch value {\nOk(number) { let own moved = source }\nErr(message) { }\n}\nprint(source[0])",
        "moved",
    );
}

#[test]
fn loop_body_own_declarations_are_reinitialized_each_iteration() {
    assert_eq!(
        execute("var i = 0\nwhile i < 3 {\nlet own source = [i]\nlet own moved = source\nprint(moved[0])\ni = i + 1\n}")
            .unwrap(),
        "0\n1\n2\n"
    );
    assert_type_error(
        "let own source = [1]\nvar i = 0\nwhile i < 1 {\nlet own moved = source\ni = i + 1\n}\nprint(source[0])",
        "moved",
    );
}

#[test]
fn conditional_loop_exits_release_own_fallthrough_and_allow_later_use() {
    let sources = [
        r#"
var i = 0
var cell = ref(1)
var weak = cell.downgrade()
while i < 1 {
    let own handle = cell
    if i == 1 { continue }
    i = i + 1
}
drop(cell)
match weak.upgrade() {
    Some(current) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var i = 0
var cell = ref(1)
var weak = cell.downgrade()
while i < 1 {
    let own handle = cell
    if i == 1 { break }
    i = i + 1
}
drop(cell)
match weak.upgrade() {
    Some(current) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var i = 0
var cell = ref(1)
var weak = cell.downgrade()
while i < 1 {
    let own handle = cell
    if i == 1 { continue }
    drop(handle)
    i = i + 1
}
drop(cell)
match weak.upgrade() {
    Some(current) { print("live") }
    None { print("dead") }
}
"#,
    ];
    for source in sources {
        assert_eq!(execute(source).unwrap(), "dead\n", "{source}");
    }
}

#[test]
fn own_values_cannot_be_printed_compared_or_aggregated() {
    let cases = [
        "let own source = [1]\nprint(source)",
        "let own source = [1]\nprint(source.clone() == source.clone())",
        "let own source = [1]\nlet values = [source]",
        "type Box = { value: [Int] }\nlet own source = [1]\nlet box = Box { value: source }",
        "let own source = [1]\nlet result: Result<[Int], String> = Ok(source)",
        "let own source = 1\nprint(source + 1)",
    ];
    for source in cases {
        assert_type_error(source, "owned");
    }
}

#[test]
fn own_bindings_are_immutable_and_explicit_drop_invalidates_them() {
    assert_type_error("let own source = [1]\nsource[0] = 2", "mutation root");
    assert_type_error("let own source = 1\nsource = 2", "immutable");
    assert_eq!(execute("let own source = [1]\ndrop(source)").unwrap(), "");
    assert_type_error(
        "let own source = [1]\ndrop(source)\nprint(source[0])",
        "dropped",
    );
    assert_type_error("let own source = 1\ndrop(source)\nsource = 2", "dropped");
    assert_type_error(
        "let own source = [1]\ndrop(source)\nsource[0] = 2",
        "dropped",
    );
    assert_type_error("let own source = 1\ndrop(source)\ndrop(source)", "dropped");
}

#[test]
fn own_reference_payloads_are_released_once_on_scope_exit_drop_clone_and_move() {
    assert_eq!(
        execute("var cell = ref(1)\nlet weak = cell.downgrade()\n{\nlet own handle = cell\n}\ndrop(cell)\nmatch weak.upgrade() {\nSome(value) { print(\"live\") }\nNone { print(\"dead\") }\n}")
            .unwrap(),
        "dead\n"
    );
    assert_eq!(
        execute("var cell = ref(1)\nlet weak = cell.downgrade()\nlet own handle = cell\nlet own copied = handle.clone()\ndrop(handle)\ndrop(cell)\nmatch weak.upgrade() {\nSome(value) { print(\"live\") }\nNone { print(\"dead\") }\n}\ndrop(copied)\nmatch weak.upgrade() {\nSome(value) { print(\"live\") }\nNone { print(\"dead\") }\n}")
            .unwrap(),
        "live\ndead\n"
    );
    assert_eq!(
        execute("var cell = ref(1)\nlet weak = cell.downgrade()\nlet own handle = cell\nlet moved = ref(handle)\ndrop(cell)\ndrop(moved)\nmatch weak.upgrade() {\nSome(value) { print(\"live\") }\nNone { print(\"dead\") }\n}")
            .unwrap(),
        "dead\n"
    );
}

#[test]
fn own_quota_failures_are_resource_errors_and_programs_remain_reusable() {
    let values = (1..=16)
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let plain = compile(&format!("let own values = [{values}]")).unwrap();
    let error = run_with_own_limit(&plain, &mut Vec::new(), 1_000, 1_000, 1 << 20, 1 << 20, 175)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert!(error.message.contains("own heap quota"));
    run_with_own_limit(&plain, &mut Vec::new(), 1_000, 1_000, 1 << 20, 1 << 20, 176).unwrap();

    let cloned = compile(&format!(
        "let own values = [{values}]\nlet own copied = values.clone()\nprint(values[0])"
    ))
    .unwrap();
    for limit in [175, 176] {
        let error = run_with_own_limit(
            &cloned,
            &mut Vec::new(),
            1_000,
            1_000,
            1 << 20,
            1 << 20,
            limit,
        )
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Resource);
        assert!(error.message.contains("own heap quota"));
    }
    let mut output = Vec::new();
    run_with_own_limit(&cloned, &mut output, 1_000, 1_000, 1 << 20, 1 << 20, 352).unwrap();
    assert_eq!(output, b"1\n");
}

#[test]
fn own_modifier_is_rejected_outside_binding_parameter_and_return_positions() {
    for source in [
        "var own source = 1",
        "let source: own Int = 1",
        "let source: [own Int] = [1]",
        "fn f(value: own Int) -> Int { return 0 }",
        "fn f() -> own own Int { return 1 }",
        "let own own = 1",
        "fn f(own own: Int) -> Int { return 0 }",
    ] {
        assert_eq!(
            compile(source).unwrap_err().kind(),
            ErrorKind::Syntax,
            "{source}"
        );
    }
}

#[test]
fn ownership_bytecode_round_trips_and_runs() {
    // One format now, so every source shape encodes identically regardless of
    // which capabilities it happens to use.
    let source = "let own source = [10, 11]\nprint(source[1])";
    assert_eq!(format_major(source), 1);
    let program = compile_legacy(source).unwrap();
    let bytes = program.to_bytes().unwrap();
    let decoded = Program::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    let mut output = Vec::new();
    run(&decoded, &mut output, 100).unwrap();
    assert_eq!(output, b"11\n");
}

#[test]
fn every_capability_uses_the_same_format() {
    // Previously each capability moved the format generation, so these sources
    // claimed different versions. They only differ by feature bits now.
    for source in [
        "print(1)",
        "let own source = [1, 2]\nlet own moved = source\nprint(moved[1])",
        "let values = [1]\nprint(values[0])",
        "let value: Result<Int, String> = Ok(1)\nprint(value)",
        "let cell = ref(1)\nprint(cell.get())",
        "fn take(own value: [Int]) -> Int { return 0 }\nlet own source = [7]\nprint(take(source))",
    ] {
        assert_eq!(format_major(source), 1, "{source}");
        let program = compile(source).unwrap();
        let decoded = Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
        assert_eq!(decoded.to_bytes().unwrap(), program.to_bytes().unwrap());
    }
}
