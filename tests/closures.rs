#[allow(dead_code)]
mod common;

use common::execute;
use runa::{ErrorKind, Program, compile, compile_legacy, compile_with_fusion, run};

fn assert_type_error(source: &str, message: &str) {
    let error = compile(source).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Type, "{source}: {error}");
    assert!(error.message.contains(message), "{source}: {error}");
}

fn version(source: &str) -> u16 {
    let bytes = compile(source).unwrap().to_bytes().unwrap();
    u16::from_le_bytes([bytes[4], bytes[5]])
}

fn legacy_version(source: &str) -> u16 {
    let bytes = compile_legacy(source).unwrap().to_bytes().unwrap();
    u16::from_le_bytes([bytes[4], bytes[5]])
}

fn execute_roundtrip(source: &str) -> String {
    let program = compile(source).unwrap();
    let program = Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 100_000).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn ordinary_captures_are_deep_value_snapshots() {
    let source = r#"
var x = 1
var xs = [1]
let read_x = fn() -> Int { return x }
let read_xs = fn() -> Int { return xs[0] }
x = 2
xs[0] = 9
print(read_x())
print(read_xs())
"#;
    assert_eq!(execute(source).unwrap(), "1\n1\n");
}

#[test]
fn ref_captures_see_latest_value_and_release_on_drop_and_scope_exit() {
    let source = r#"
var r = ref(1)
let read = fn() -> Result<Int, String> { return r.get() }
r.set(7)
match read() {
    Ok(value) { print(value) }
    Err(message) { print(message) }
}
var weak = r.downgrade()
let hold = fn() -> Ref<Int> { return r }
drop(read)
drop(hold)
drop(r)
match weak.upgrade() {
    Some(_) { print("live") }
    None { print("dead") }
}
var scoped = ref(2)
var scoped_weak = scoped.downgrade()
{
    let capture = fn() -> Ref<Int> { return scoped }
}
drop(scoped)
match scoped_weak.upgrade() {
    Some(_) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(source).unwrap(), "7\ndead\ndead\n");
}

#[test]
fn own_capture_moves_and_requires_an_own_closure_binding() {
    assert_eq!(
        execute("let own x = [4]\nlet own f = fn() -> Int { return x[0] }\nprint(f())").unwrap(),
        "4\n"
    );
    assert_type_error(
        "let own x = [4]\nlet f = fn() -> Int { return x[0] }",
        "owned value",
    );
    assert_type_error(
        "let own x = [4]\nlet own f = fn() -> Int { return x[0] }\nprint(x[0])",
        "moved",
    );
}

#[test]
fn repeated_own_capture_projection_does_not_move_the_capture() {
    let source = r#"
let own x = [7]
let own f = fn() -> Int {
    print(x[0])
    return x[0] + 1
}
print(f())
"#;
    assert_eq!(execute(source).unwrap(), "7\n8\n");
}

#[test]
fn dropping_a_captured_ref_invalidates_the_capture_statically() {
    let source = r#"
var r = ref(1)
let f = fn() -> Int {
    drop(r)
    return 0
}
print(f())
print(r.get())
"#;
    assert_eq!(execute(source).unwrap(), "0\nOk(1)\n");
    assert_type_error(
        "var r = ref(1)\nlet f = fn() -> Int {\ndrop(r)\nlet value = r.get()\nreturn 0\n}\nprint(f())",
        "has been dropped",
    );
}

#[test]
fn own_closure_calls_consume_and_clone_is_explicit() {
    let source = r#"
let own f = fn(x: Int) -> Int { return x + 1 }
let own g = f.clone()
print(f(2))
print(g(3))
"#;
    assert_eq!(execute(source).unwrap(), "3\n4\n");
    assert_type_error(
        "let own f = fn(x: Int) -> Int { return x + 1 }\nprint(f(1))\nprint(f(2))",
        "moved",
    );
    assert_type_error(
        "let own f = fn(x: Int) -> Int { return x + 1 }\nlet g = f.clone()",
        "owned value",
    );
    assert_eq!(
        execute("let f = fn(x: Int) -> Int { return x + 1 }\nprint(f(1))\nprint(f(2))").unwrap(),
        "2\n3\n"
    );
}

#[test]
fn parameters_and_locals_shadow_captured_names() {
    let source = r#"
var x = 1
let parameter = fn(x: Int) -> Int { return x }
let local = fn() -> Int {
    let x = 5
    return x
}
let block = fn() -> Int {
    {
        let x = 7
        print(x)
    }
    return x
}
print(parameter(2))
print(local())
print(block())
print(x)
"#;
    assert_eq!(execute(source).unwrap(), "2\n5\n7\n1\n1\n");
}

#[test]
fn forward_function_values_and_function_parameters_and_results_work() {
    let source = r#"
let f = later
print(f(3))
fn later(x: Int) -> Int { return x + 1 }
fn apply(g: fn(Int) -> Int, x: Int) -> Int { return g(x) }
fn make() -> fn(Int) -> Int { return fn(x: Int) -> Int { return x * 2 } }
print(apply(later, 4))
print(make()(5))
fn outer() -> fn(Int) -> fn(Int) -> Int {
    return fn(x: Int) -> fn(Int) -> Int {
        return fn(y: Int) -> Int { return x + y }
    }
}
print(outer()(2)(3))
"#;
    assert_eq!(execute(source).unwrap(), "4\n5\n10\n5\n");
}

#[test]
fn function_types_compose_with_aggregates_results_options_and_refs() {
    let source = r#"
type Holder = { f: fn(Int) -> Int }
fn inc(x: Int) -> Int { return x + 1 }
fn option_id(o: Option<fn(Int) -> Int>) -> Option<fn(Int) -> Int> { return o }
let holder = Holder { f: inc }
print((holder.f)(2))
let fs: [fn(Int) -> Int] = [inc, fn(x: Int) -> Int { return x + 10 }]
print(fs[0](2))
print(fs[1](2))
let result: Result<fn(Int) -> Int, String> = Ok(inc)
match result {
    Ok(f) { print(f(4)) }
    Err(message) { print(message) }
}
var cell: Ref<fn(Int) -> Int> = ref(inc)
match cell.get() {
    Ok(f) { print(f(5)) }
    Err(message) { print(message) }
}
var weak = cell.downgrade()
match weak.upgrade() {
    Some(strong) {
        match strong.get() {
            Ok(f) { print(f(6)) }
            Err(message) { print(message) }
        }
    }
    None { print("dead") }
}
"#;
    assert_eq!(execute(source).unwrap(), "3\n3\n12\n5\n6\n7\n");
}

#[test]
fn branch_move_and_drop_states_merge_conservatively() {
    assert_eq!(
        execute(
            "let own x = [1]\nif true { let own left = x } else { let own right = x }\nprint(0)"
        )
        .unwrap(),
        "0\n"
    );
    assert_type_error(
        "let own x = [1]\nif true { let own moved = x }\nprint(x[0])",
        "moved",
    );
    assert_type_error(
        "let own x = [1]\nif false { } else { let own moved = x }\nprint(x[0])",
        "moved",
    );
    assert_type_error(
        "let f = fn() -> Int { return 1 }\nif true { drop(f) }\nprint(f())",
        "dropped",
    );
    assert!(compile(
        "let own x = 1\nlet r: Result<Bool, String> = Ok(true)\nmatch r {\nOk(b) { if b { let own left = x } }\nErr(e) { let own right = x }\n}\nprint(0)"
    )
    .is_ok());
}

#[test]
fn each_loop_iteration_creates_a_fresh_closure_environment() {
    let source = r#"
var i = 0
while i < 3 {
    let f = fn() -> Int { return i }
    print(f())
    i = i + 1
}
var j = 0
while j < 2 {
    let own x = [j]
    let own f = fn() -> Int { return x[0] }
    print(f())
    j = j + 1
}
"#;
    assert_eq!(execute(source).unwrap(), "0\n1\n2\n0\n1\n");
}

#[test]
fn drop_releases_owned_environments_and_invalidates_bindings() {
    let source = r#"
var r = ref(1)
var weak = r.downgrade()
let own box = [r]
let own f = fn() -> Ref<Int> { return box[0] }
drop(f)
drop(r)
match weak.upgrade() {
    Some(_) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(source).unwrap(), "dead\n");
    assert_type_error(
        "let f = fn() -> Int { return 1 }\ndrop(f)\nprint(f())",
        "dropped",
    );
}

#[test]
fn recursive_closures_are_rejected_explicitly() {
    for source in [
        "let f = fn() -> Int { return f() }",
        "let f = fn() -> Int { return f }",
        "let f = fn() -> fn() -> Int { return fn() -> Int { return f() } }",
    ] {
        assert_type_error(source, "recursive");
    }
}

#[test]
fn closure_type_and_ownership_errors_are_rejected() {
    for source in [
        "let f = fn(x: Int) -> Int { return x }\nprint(f())",
        "let f = fn(x: Int) -> Int { return x }\nprint(f(true))",
        "let f = fn() -> Int { return \"bad\" }",
        "let x = 1\nprint(x())",
        "var x = 1\nlet f = fn() -> Int { x = 2\nreturn x }",
        "let f = fn() -> Int { return 1 }\nprint(f == f)",
        "let f = fn() -> Int { return 1 }\nlet fs: [fn() -> Int] = [f]\nprint(fs == fs)",
        "let own x = [5]\nlet own f = fn() -> Int { return x[0] }\nlet shared = ref(f)",
        "let own x = [5]\nlet own f = fn() -> Int { return x[0] }\nvar cell = ref(fn() -> Int { return 0 })\ncell.set(f)",
        "let own x = [5]\nlet own a = [fn() -> Int { return x[0] }]\nlet shared = ref(a)",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
    for (source, message) in [
        (
            "let own x = [5]\nlet own f = fn() -> Int { return x[0] }\nlet shared = ref(f)",
            "cannot be moved into a Ref",
        ),
        (
            "let own x = [5]\nlet own f = fn() -> Int { return x[0] }\nvar cell = ref(fn() -> Int { return 0 })\ncell.set(f)",
            "cannot be moved into a Ref",
        ),
        (
            "let own x = [5]\nlet own f = fn() -> Int { return x[0] }\nlet own g = f.clone()\nlet shared = ref(g)",
            "cannot be moved into a Ref",
        ),
    ] {
        assert_type_error(source, message);
    }
    assert_eq!(
        execute(
            "let n = 3\n\
             let f = fn(x: Int) -> Int { return x + n }\n\
             let shared = ref(f)\n\
             match shared.get() {\n\
             Ok(g) { print(g(4)) }\n\
             Err(message) { print(message) }\n\
             }"
        )
        .unwrap(),
        "7\n"
    );
    for source in [
        "let f = fn(own x: Int) -> Int { return x }",
        "let f = fn(x: Int) -> own Int { return x }",
    ] {
        assert_eq!(compile(source).unwrap_err().kind(), ErrorKind::Syntax);
    }
}

#[test]
fn nested_capture_in_a_branch_and_escaped_return() {
    let source = "var base = 10\n\
        let make = fn(deep: Bool) -> fn(Int) -> Int {\n\
        var leaf = 1\n\
        return fn(x: Int) -> Int {\n\
        if deep { return x + base + leaf }\n\
        return x + base\n\
        }\n\
        }\n\
        let f = make(true)\n\
        print(f(5))";
    assert_eq!(execute(source).unwrap(), "16\n");
    assert_eq!(version(source), 8);
    assert_eq!(legacy_version(source), 7);
    assert_eq!(execute_roundtrip(source), "16\n");
}

#[test]
fn top_level_own_functions_remain_directly_callable_but_are_not_values() {
    assert_eq!(
        execute("fn take(own x: Int) -> Int { return 0 }\nlet own x = 9\nprint(take(x))").unwrap(),
        "0\n"
    );
    assert_type_error(
        "fn take(own x: Int) -> Int { return x }\nlet f = take",
        "cannot be used as a value",
    );
    assert_type_error(
        "fn make() -> own Int { let own x = 1\nreturn x }\nlet f = make",
        "cannot be used as a value",
    );
}

#[test]
fn single_file_regression_roundtrips_and_selects_v8_by_default() {
    let source = "fn inc(x: Int) -> Int { return x + 1 }\nlet f = fn(x: Int) -> Int { return inc(x) }\nprint(f(2))";
    assert_eq!(version(source), 8);
    assert_eq!(legacy_version(source), 7);
    assert_eq!(execute_roundtrip(source), "3\n");
    for fuse in [false, true] {
        let program = compile_with_fusion(source, fuse).unwrap();
        let mut output = Vec::new();
        run(&program, &mut output, 100_000).unwrap();
        assert_eq!(output, b"3\n");
    }
    assert_eq!(
        version("fn inc(x: Int) -> Int { return x + 1 }\nprint(inc(2))"),
        8
    );
    assert_eq!(version("let own x = 1\ndrop(x)"), 8);
    assert_eq!(
        legacy_version("fn inc(x: Int) -> Int { return x + 1 }\nprint(inc(2))"),
        1
    );
    assert_eq!(legacy_version("let own x = 1\ndrop(x)"), 6);
}
