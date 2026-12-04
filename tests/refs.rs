#[allow(dead_code)]
mod common;

use common::execute;
use runa::{ErrorKind, compile, run_with_rc_limit};

#[test]
fn ref_get_set_and_identity() {
    let source = r#"
var r = ref(1)
let copy = r
print(copy == r)
print(r.set(2))
print(r.get())
"#;
    assert_eq!(execute(source).unwrap(), "true\nOk(2)\nOk(2)\n");
}

#[test]
fn ref_aggregate_values_are_copied_on_get() {
    let source = r#"
fn read(r: Ref<[Int]>) -> [Int] {
    match r.get() {
        Ok(value) { return value }
        Err(message) { return [] }
    }
}
var r = ref([1])
var value = read(r)
value[0] = 2
print(r.get())
"#;
    assert_eq!(execute(source).unwrap(), "Ok([1])\n");
}

#[test]
fn weak_upgrade_reports_live_and_dead_references() {
    let live = r#"
var r = ref(1)
var weak = r.downgrade()
match weak.upgrade() {
    Some(strong) { print(strong.get()) }
    None { print("dead") }
}
"#;
    assert_eq!(execute(live).unwrap(), "Ok(1)\n");

    let dead = r#"
var r = ref(1)
var weak = r.downgrade()
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(dead).unwrap(), "dead\n");
}

#[test]
fn method_receivers_do_not_leak_strong_counts() {
    let source = r#"
var r = ref(1)
var weak = r.downgrade()
print(r.get())
print(r.set(2))
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(source).unwrap(), "Ok(1)\nOk(2)\ndead\n");
}

#[test]
fn equality_releases_all_reference_operands() {
    let sources = [
        r#"
var i = 0
while i < 2 {
    let r = ref(i)
    print(r == r)
    i = i + 1
}
print(9)
"#,
        r#"
var i = 0
while i < 2 {
    let r = ref(i)
    let weak = r.downgrade()
    print(weak == weak)
    drop(r)
    i = i + 1
}
print(9)
"#,
        r#"
var i = 0
while i < 2 {
    let r = ref(i)
    let values = [r]
    print(values == values)
    i = i + 1
}
print(9)
"#,
    ];
    for source in sources {
        let program = compile(source).unwrap();
        let mut output = Vec::new();
        run_with_rc_limit(&program, &mut output, 1_000, 100, 1024, 80).unwrap();
        assert_eq!(output, b"true\ntrue\n9\n", "{source}");
    }
}

#[test]
fn scope_exit_releases_ref_copies() {
    let source = r#"
var r = ref(1)
var weak = r.downgrade()
{
    let copy = r
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(source).unwrap(), "dead\n");
}

#[test]
fn conditional_drop_preserves_scope_and_loop_cleanup() {
    let sources = [
        r#"
var r = ref(1)
var weak = r.downgrade()
{
    let copy = r
    drop(copy)
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var r = ref(1)
var weak = r.downgrade()
{
    let copy = r
    if true { drop(copy) }
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var r = ref(1)
var weak = r.downgrade()
{
    let copy = r
    if false { drop(copy) }
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var i = 0
var r = ref(1)
var weak = r.downgrade()
while i < 1 {
    let copy = r
    if false { drop(copy) }
    i = i + 1
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var r = ref(1)
var weak = r.downgrade()
while true {
    let copy = r
    if false { drop(copy) }
    break
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var i = 0
var r = ref(1)
var weak = r.downgrade()
while i < 1 {
    let copy = r
    if false { drop(copy) }
    i = i + 1
    continue
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
    ];
    for source in sources {
        assert_eq!(execute(source).unwrap(), "dead\n", "{source}");
    }
}

#[test]
fn conditional_drop_does_not_consume_rc_quota() {
    let program =
        compile("{\nvar r = ref(1)\nif false { drop(r) }\n}\nvar s = ref(2)\nprint(s.get())")
            .unwrap();
    let mut output = Vec::new();
    run_with_rc_limit(&program, &mut output, 100, 100, 1024, 80).unwrap();
    assert_eq!(output, b"Ok(2)\n");
}

#[test]
fn break_and_continue_release_loop_scope_copies() {
    let break_source = r#"
var r = ref(1)
var weak = r.downgrade()
while true {
    let copy = r
    break
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(break_source).unwrap(), "dead\n");

    let continue_source = r#"
var i = 0
var r = ref(1)
var weak = r.downgrade()
while i < 2 {
    let copy = r
    i = i + 1
    continue
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(continue_source).unwrap(), "dead\n");
}

#[test]
fn conditional_loop_exits_preserve_fallthrough_cleanup() {
    let sources = [
        r#"
var i = 0
var r = ref(1)
var weak = r.downgrade()
while i < 1 {
    let copy = r
    if i == 1 { continue }
    i = i + 1
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
        r#"
var i = 0
var r = ref(1)
var weak = r.downgrade()
while i < 1 {
    let copy = r
    if i == 1 { break }
    i = i + 1
}
drop(r)
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#,
    ];
    for source in sources {
        assert_eq!(execute(source).unwrap(), "dead\n", "{source}");
    }
}

#[test]
fn function_return_releases_frame_locals() {
    let source = r#"
fn make_weak() -> WeakRef<Int> {
    let r = ref(1)
    return r.downgrade()
}
var weak = make_weak()
match weak.upgrade() {
    Some(strong) { print("live") }
    None { print("dead") }
}
"#;
    assert_eq!(execute(source).unwrap(), "dead\n");
}

#[test]
fn dropped_bindings_cannot_be_used() {
    let error = compile("var r = ref(1)\ndrop(r)\nprint(r)").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Type);
    assert!(error.message.contains("dropped"));
}

#[test]
fn rc_quota_is_independent_and_reported_as_resource() {
    let program = compile("var r = ref(1)").unwrap();
    let error = run_with_rc_limit(&program, &mut Vec::new(), 100, 100, 1024, 0).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert!(error.message.contains("RC heap quota"));
}
