use super::*;

fn resolve(source: &str) -> Result<ResolvedProgram, Error> {
    let statements = crate::parser::parse(crate::lexer::scan(source)?)?;
    check(&statements)
}

fn error(source: &str) -> Error {
    resolve(source).err().expect("expected semantic error")
}

#[test]
fn ref_methods_have_static_result_types() {
    let resolved = resolve(
        r#"
fn use_ref(r: Ref<Int>) -> Result<Int, String> {
    let value = r.get()?
    r.set(value + 1)?
    let weak = r.downgrade()
    match weak.upgrade() {
        Some(strong) {
            let current = strong.get()?
            return Ok(current)
        }
        None { return Ok(0) }
    }
}
"#,
    )
    .unwrap();
    assert!(resolved.type_table.contains(&TypeDesc::Ref(TypeId(0))));
    assert!(resolved.type_table.contains(&TypeDesc::WeakRef(TypeId(0))));
    assert!(
        resolved.type_table.contains(&TypeDesc::Option(TypeId(
            resolved
                .type_table
                .iter()
                .position(|ty| *ty == TypeDesc::Ref(TypeId(0)))
                .unwrap() as u32,
        )))
    );
    assert!(resolved.type_table.contains(&TypeDesc::Result {
        ok: TypeId(0),
        err: TypeId(2),
    }));
    assert_eq!(
        resolved
            .native_calls
            .values()
            .filter(|native| matches!(native, NativeFunction::RefGet))
            .count(),
        2
    );
    assert!(
        resolved
            .native_calls
            .values()
            .any(|native| matches!(native, NativeFunction::RefSet))
    );
    assert!(
        resolved
            .native_calls
            .values()
            .any(|native| matches!(native, NativeFunction::WeakDowngrade))
    );
    assert!(
        resolved
            .native_calls
            .values()
            .any(|native| matches!(native, NativeFunction::WeakUpgrade))
    );
}

#[test]
fn ref_constructor_infers_and_interns_types() {
    let resolved = resolve("var a = ref(1)\nvar b: Ref<Int> = a\nvar c = ref(ref(1))").unwrap();
    assert_eq!(resolved.bindings[0].ty, resolved.bindings[1].ty);
    assert_eq!(
        resolved
            .type_table
            .iter()
            .filter(|ty| **ty == TypeDesc::Ref(TypeId(0)))
            .count(),
        1
    );
    assert!(
        resolved.type_table.contains(&TypeDesc::Ref(
            resolved
                .type_table
                .iter()
                .position(|ty| *ty == TypeDesc::Ref(TypeId(0)))
                .map(|index| TypeId(index as u32))
                .unwrap()
        ))
    );
    assert_eq!(
        resolved
            .native_calls
            .values()
            .filter(|native| matches!(native, NativeFunction::Ref))
            .count(),
        3
    );
}

#[test]
fn ref_uses_expected_inner_type_for_contextual_literals() {
    for source in [
        "var r: Ref<Int> = ref(1)",
        "var r: Ref<[Int]> = ref([])",
        "var r: Ref<Result<Int, String>> = ref(Ok(1))",
        "var r: Ref<Ref<Int>> = ref(ref(1))",
        "fn f() -> Ref<[Int]> { return ref([]) }",
    ] {
        assert!(resolve(source).is_ok(), "{source}");
    }
    for source in [
        "var r: Ref<Int> = ref(true)",
        "var r: Ref<String> = ref(1)",
        "var r: Ref<Ref<Int>> = ref(1)",
    ] {
        assert!(error(source).message.contains("type mismatch"), "{source}");
    }
}

#[test]
fn ref_set_uses_pointee_type_for_arguments() {
    for source in [
        "fn f(r: Ref<[Int]>) -> Result<[Int], String> { return r.set([]) }",
        "fn f(r: Ref<Result<Int, String>>) -> Result<Result<Int, String>, String> { return r.set(Ok(1)) }",
        "var r = ref(ref(1))\nr.set(ref(2))",
    ] {
        assert!(resolve(source).is_ok(), "{source}");
    }
    for source in [
        "fn f(r: Ref<String>) -> Result<String, String> { return r.set(1) }",
        "var r = ref(ref(1))\nr.set(2)",
        "var r = ref(1)\nr.set(\"bad\")",
    ] {
        assert!(error(source).message.contains("type mismatch"), "{source}");
    }
}

#[test]
fn method_receiver_arity_and_argument_types_are_checked() {
    for (source, message) in [
        ("var r = ref(1)\nr.get(1)", "expects 0 arguments"),
        ("var r = ref(1)\nr.set()", "expects 1 arguments"),
        ("var r = ref(1)\nr.set(\"bad\")", "type mismatch"),
        ("var r = ref(1)\nr.missing()", "not supported on Ref"),
        (
            "var r = ref(1)\nvar x = r.get().get()",
            "requires a Ref or WeakRef",
        ),
        (
            "var r = ref(1)\nvar w = r.downgrade()\nvar x = w.get()",
            "not supported on WeakRef",
        ),
        (
            "var r = ref(1)\nvar w = r.downgrade()\nw.upgrade(1)",
            "expects 0 arguments",
        ),
        ("var x = 1\nx.get()", "requires a Ref or WeakRef"),
        ("ref()", "expects 1 arguments"),
    ] {
        assert!(
            error(source).message.contains(message),
            "{source}: {message}"
        );
    }
}

#[test]
fn option_match_accepts_some_and_none_in_either_order() {
    for source in [
        r#"fn f(x: Option<Int>) -> Int {
            match x {
                Some(value) { return value }
                None { return 0 }
            }
        }"#,
        r#"fn f(x: Option<Int>) -> Int {
            match x {
                None { return 0 }
                Some(value) { return value }
            }
        }"#,
    ] {
        assert!(resolve(source).is_ok());
    }
}

#[test]
fn option_match_requires_exactly_some_and_none() {
    for source in [
        r#"fn f(x: Option<Int>) -> Int {
            match x { Some(value) { return value } }
        }"#,
        r#"fn f(x: Option<Int>) -> Int {
            match x { None { return 0 } }
        }"#,
        r#"fn f(x: Option<Int>) -> Int {
            match x {
                Some(a) { return a }
                Some(b) { return b }
            }
        }"#,
        r#"fn f(x: Option<Int>) -> Int {
            match x {
                Some(a) { return a }
                Ok(b) { return b }
            }
        }"#,
        r#"fn f(x: Option<Int>) -> Int {
            match x {
                None { return 0 }
                None { return 1 }
            }
        }"#,
        r#"fn f(x: Option<Int>) -> Int {
            match x {
                Ok(a) { return a }
                Err(b) { return 0 }
            }
        }"#,
        r#"fn f(x: Result<Int, String>) -> Int {
            match x {
                Some(a) { return a }
                None { return 0 }
            }
        }"#,
    ] {
        assert!(resolve(source).is_err(), "{source}");
    }
}

#[test]
fn option_has_no_expression_constructors_or_try() {
    assert!(error("var x = Some(1)").message.contains("match patterns"));
    assert!(error("var x = None()").message.contains("match patterns"));
    assert!(resolve("var x = None").is_err());
    assert!(
        error("fn f(x: Option<Int>) -> Int { return x? }")
            .message
            .contains("operand must be Result")
    );
}

#[test]
fn dropped_bindings_cannot_be_read_assigned_or_mutated() {
    for source in [
        "var r = ref(1)\ndrop(r)\nprint(r)",
        "var r = ref(1)\ndrop(r)\nr = ref(2)",
        "var r = ref(1)\ndrop(r)\nr.get()",
        "type Box = { value: Int }\nvar b = Box { value: 1 }\ndrop(b)\nb.value = 2",
        "var r = ref(1)\n{ drop(r) }\nprint(r)",
        "var r = ref(1)\ndrop(r)\nvar alias = r",
        "fn id(x: Int) -> Int { return x }\nvar r = ref(1)\ndrop(r)\nid(r)",
        "var r = ref(1)\nvar xs = [0]\ndrop(r)\nprint(xs[r])",
        "var r = ref(1)\nvar xs = [0]\ndrop(r)\nxs[r] = 1",
        "fn f() -> Int {\nvar r = ref(1)\ndrop(r)\nreturn r\n}",
    ] {
        assert!(error(source).message.contains("dropped"), "{source}");
    }
    let use_after_drop = error("var r = ref(1)\ndrop(r)\nprint(r)");
    assert_eq!(use_after_drop.kind(), crate::ErrorKind::Type);
    assert_eq!(use_after_drop.position.line, 3);
    assert_eq!(use_after_drop.position.column, 7);
    assert!(
        error("var r = ref(1)\ndrop(r)\ndrop(r)")
            .message
            .contains("dropped")
    );
    assert!(error("drop(missing)").message.contains("unknown variable"));
    assert!(resolve("var r = ref(1)\nprint(r)\ndrop(r)").is_ok());
}

#[test]
fn drop_allows_immutable_locals_and_shadowing() {
    assert!(resolve("let r = ref(1)\ndrop(r)").is_ok());
    assert!(resolve("var r = ref(1)\n{\nvar r = ref(2)\ndrop(r)\n}\nprint(r)").is_ok());
    let resolved = resolve("var r = ref(1)\ndrop(r)").unwrap();
    assert_eq!(resolved.references.len(), 1);
}

#[test]
fn ownership_resolution_tracks_bindings_signatures_and_owned_expressions() {
    let resolved = resolve(
        "fn make(own values: [Int]) -> own [Int] { return values }\nlet own source = [1]\nlet own cloned = source.clone()\nlet own moved = make(cloned)",
    )
    .unwrap();
    assert!(resolved.uses_own);
    assert_eq!(resolved.function_param_owns, vec![vec![true]]);
    assert_eq!(resolved.function_result_owns, vec![true]);
    assert!(
        resolved
            .bindings
            .iter()
            .filter(|binding| binding.own)
            .count()
            >= 3
    );
    assert!(!resolved.own_exprs.is_empty());
}

#[test]
fn ownership_moves_are_conservative_across_branches_and_loops() {
    for source in [
        "let own source = [1]\nif true { let own moved = source }\nprint(source[0])",
        "let own source = [1]\nif true { } else { let own moved = source }\nprint(source[0])",
        "let own source = [1]\nvar i = 0\nwhile i < 1 { let own moved = source\ni = i + 1 }\nprint(source[0])",
        "fn step(own value: Int) -> Bool { return false }\nlet own source = 1\nwhile step(source) { }",
    ] {
        let error = error(source);
        assert_eq!(error.kind(), crate::ErrorKind::Type);
        assert!(error.message.contains("moved"), "{source}: {error}");
    }
    assert!(resolve(
        "let own source = [1]\nif true { let own left = source } else { let own right = source }\nprint(0)"
    )
    .is_ok());
    assert!(resolve(
        "var i = 0\nwhile i < 2 { let own source = [i]\nlet own moved = source\nprint(moved[0])\ni = i + 1 }"
    )
    .is_ok());
}

#[test]
fn ownership_rejects_value_contexts_and_accepts_ref_of_either_ownership() {
    for source in [
        "let own source = [1]\nlet plain = source",
        "let own source = [1]\nprint(source)",
        "let own source = [1]\nlet values = [source]",
        "fn take(value: Int) -> Int { return value }\nlet own source = 1\ntake(source)",
        "fn take(own value: Int) -> Int { return 0 }\ntake(1)",
        "fn make() -> own Int { return 1 }",
    ] {
        assert_eq!(error(source).kind(), crate::ErrorKind::Type, "{source}");
    }
    assert!(resolve("let own source = [1]\nlet cell = ref(source)").is_ok());
    assert!(resolve("let cell = ref([1])").is_ok());
    assert!(resolve("let own source = 1\ndrop(source)").is_ok());
    assert!(
        error("let own source = 1\ndrop(source)\nprint(source)")
            .message
            .contains("dropped")
    );
}

#[test]
fn closure_captures_are_deduplicated_in_first_use_order() {
    let resolved =
        resolve("var a = 1\nvar b = 2\nlet f = fn() -> Int { return a + b + a }").unwrap();
    let closure = resolved.closures.values().next().unwrap();
    assert_eq!(closure.captures.len(), 2);
    assert_eq!(closure.captures[0].name, "a");
    assert_eq!(closure.captures[0].slot, 0);
    assert_eq!(closure.captures[1].name, "b");
    assert_eq!(closure.captures[1].slot, 1);
    assert!(!closure.captures[0].own);
    assert!(resolved.function_refs.is_empty());
}

#[test]
fn closure_parameters_and_locals_shadow_outer_bindings() {
    for (source, expected) in [
        ("var x = 1\nlet f = fn(x: Int) -> Int { return x }", 0),
        ("var x = 1\nlet f = fn() -> Int { let x = 2\nreturn x }", 0),
        (
            "var x = 1\nlet f = fn() -> Int { { let x = 3\nprint(x) }\nreturn x }",
            1,
        ),
    ] {
        let resolved = resolve(source).unwrap();
        let closure = resolved.closures.values().next().unwrap();
        assert_eq!(closure.captures.len(), expected, "{source}");
    }
}

#[test]
fn nested_closures_propagate_outer_captures() {
    let resolved =
        resolve("var x = 1\nlet outer = fn() -> fn() -> Int { return fn() -> Int { return x } }")
            .unwrap();
    assert_eq!(resolved.closures.len(), 2);
    let outer = resolved
        .closures
        .values()
        .find(|closure| {
            closure
                .captures
                .iter()
                .any(|capture| resolved.bindings[capture.source.0].function.is_none())
        })
        .unwrap();
    let inner = resolved
        .closures
        .values()
        .find(|closure| closure.template != outer.template)
        .unwrap();
    assert_eq!(outer.captures.len(), 1);
    assert_eq!(inner.captures.len(), 1);
    assert_eq!(
        resolved.bindings[inner.captures[0].source.0].function,
        Some(outer.template)
    );
}

#[test]
fn closure_function_values_reject_recursion_own_promotion_and_equality() {
    assert!(
        error("let f = fn() -> Int { return f() }")
            .message
            .contains("recursive")
    );
    assert!(
        error("let f = fn() -> Int { return f }")
            .message
            .contains("recursive")
    );
    assert!(
        error("fn take(own x: Int) -> Int { return x }\nlet f = take")
            .message
            .contains("cannot be used as a value")
    );
    assert!(
        error("let f = fn() -> Int { return 1 }\nprint(f == f)")
            .message
            .contains("equality")
    );
    assert!(
        error("let f = fn() -> Int { return 1 }\nlet fs: [fn() -> Int] = [f]\nprint(fs == fs)")
            .message
            .contains("equality")
    );
    assert!(resolve("let f = fn() -> Int { return 1 }\nvar r = ref(f)\nprint(r == r)").is_ok());
}

#[test]
fn legacy_result_match_and_record_get_set_fields_still_work() {
    assert!(
        resolve(
            r#"
type Box = { get: Int, set: Int }
fn f(x: Result<Int, String>) -> Int {
    match x {
        Ok(value) { return value }
        Err(message) { return 0 }
    }
}
var b = Box { get: 1, set: 2 }
print(b.get)
print(b.set)
"#
        )
        .is_ok()
    );
    assert!(
        error("type Box = { get: Int }\nvar b = Box { get: 1 }\nb.get()")
            .message
            .contains("requires a Ref or WeakRef")
    );
}
