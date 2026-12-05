#[allow(dead_code)]
mod common;

use runa::{Budget, BudgetPool, ErrorKind, Position, compile, run, run_with_budget};

use common::{FailingWriter, execute};

/// Runs with only the stack (value-slot) budget constrained, matching what the
/// removed `run_with_value_slot_limit` used to express.
fn run_with_slot_budget(
    program: &runa::Program,
    output: &mut Vec<u8>,
    instruction_limit: u64,
    slot_limit: u64,
) -> Result<(), runa::Error> {
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool {
        soft: instruction_limit,
        hard: instruction_limit,
    };
    budget.stack = BudgetPool {
        soft: slot_limit,
        hard: slot_limit,
    };
    run_with_budget(program, output, &budget, &mut |_| true).map(|_| ())
}

#[test]
fn vm_value_slot_budget_checks_initial_locals_calls_and_operand_growth() {
    let program = compile("let first = 1\nlet second = 2\nprint(first + second)").unwrap();
    let mut output = Vec::new();
    run_with_slot_budget(&program, &mut output, 100, 4).unwrap();
    assert_eq!(output, b"3\n");
    let error = run_with_slot_budget(&program, &mut Vec::new(), 100, 3).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 1, column: 1 });

    let expression = compile("print(1 + 2)").unwrap();
    let error = run_with_slot_budget(&expression, &mut Vec::new(), 100, 1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 1, column: 1 });
    let mut output = Vec::new();
    run_with_slot_budget(&expression, &mut output, 100, 2).unwrap();
    assert_eq!(output, b"3\n");

    let function = compile(
        "fn add(a: Int, b: Int) -> Int { let temp = a; return temp + b }\nprint(add(2, 3))",
    )
    .unwrap();
    let error = run_with_slot_budget(&function, &mut Vec::new(), 100, 2).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 2, column: 7 });
    let mut output = Vec::new();
    run_with_slot_budget(&function, &mut output, 100, 5).unwrap();
    assert_eq!(output, b"5\n");

    let mut output = Vec::new();
    run_with_slot_budget(&function, &mut output, 100, 5).unwrap();
    assert_eq!(output, b"5\n");
}
#[test]
fn integer_boolean_string_and_precedence() {
    assert_eq!(
        execute("let n = 2 + 3 * 4\nprint(n)\nprint(true)\nprint(\"runa\")\nprint(1_000 == 1000)")
            .unwrap(),
        "14\ntrue\nruna\ntrue\n"
    );
}

#[test]
fn for_in_iterates_arrays_and_projects_the_binding() {
    assert_eq!(
        execute("for x in [1, 2, 3] { print(x) }").unwrap(),
        "1\n2\n3\n"
    );
    // The bound is the snapshot taken before the body runs, so the loop is
    // unaffected by anything the body does to a later element.
    assert_eq!(
        execute("for x in [\"a\", \"b\"] { print(x + \"!\") }").unwrap(),
        "a!\nb!\n"
    );
    // Nested loops each keep their own cursor.
    assert_eq!(
        execute("for x in [1, 2] { for y in [10, 20] { print(x * 10 + y) } }").unwrap(),
        "20\n30\n30\n40\n"
    );
    assert_eq!(
        execute("var total = 0\nfor x in [1, 2, 3, 4] { total = total + x }\nprint(total)")
            .unwrap(),
        "10\n"
    );
}

#[test]
fn for_in_supports_break_and_continue_that_advance() {
    // `continue` must not skip the cursor's increment, or the loop never ends.
    assert_eq!(
        execute("for x in [1, 2, 3, 4] { if x == 2 { continue }\nprint(x) }").unwrap(),
        "1\n3\n4\n"
    );
    assert_eq!(
        execute("for x in [1, 2, 3] { if x == 3 { break }\nprint(x) }").unwrap(),
        "1\n2\n"
    );
}

#[test]
fn for_in_iterates_ranges_half_open() {
    assert_eq!(execute("for x in 0..3 { print(x) }").unwrap(), "0\n1\n2\n");
    // Half-open: the end is excluded, and an empty or reversed range simply
    // runs zero times rather than erroring.
    assert_eq!(
        execute("for x in 3..3 { print(x) }\nprint(\"none\")").unwrap(),
        "none\n"
    );
    assert_eq!(
        execute("for i in 2..5 { print(i * i) }").unwrap(),
        "4\n9\n16\n"
    );
    // The end is snapshotted before the loop, so shrinking `n` from the body
    // cannot stop the iteration early.
    assert_eq!(
        execute("var n = 4\nfor x in 0..n { if x == 1 { n = 1 }\nprint(x) }").unwrap(),
        "0\n1\n2\n3\n"
    );
}

#[test]
fn for_in_rejects_iterating_a_non_iterable() {
    for (source, message) in [
        ("for x in 1 { print(x) }", "requires an array or range"),
        (
            "for x in \"abc\" { print(x) }",
            "requires an array or range",
        ),
    ] {
        let error = compile(source).unwrap_err();
        assert!(error.message.contains(message), "{source}: {error}");
    }
}

#[test]
fn conditionals_and_short_circuit() {
    let source = "if false { print(0) } else { print(7) }\nprint(false && (1 / 0 == 0))\nprint(true || (1 / 0 == 0))";
    assert_eq!(execute(source).unwrap(), "7\nfalse\ntrue\n");
}

#[test]
fn resolved_bindings_preserve_shadowing_and_reuse_scope_slots() {
    let source = "\
var outer = 10\n\
if true {\n\
    let outer: Bool = true\n\
    print(outer)\n\
} else {\n\
    let other: String = \"unused\"\n\
}\n\
var i = 0\n\
var sum = 0\n\
while i < 3 {\n\
    let temporary = i\n\
    sum = sum + temporary\n\
    i = i + 1\n\
}\n\
print(outer)\n\
print(sum)";
    assert_eq!(execute(source).unwrap(), "true\n10\n3\n");
}

#[test]
fn resolved_bindings_keep_function_parameters_separate_from_locals() {
    let source = "\
fn combine(value: Int) -> Int {\n\
    { let value: Bool = true; print(value) }\n\
    let next: Int = value + 1\n\
    return next\n\
}\n\
print(combine(8))";
    assert_eq!(execute(source).unwrap(), "true\n9\n");
}

#[test]
fn resolved_binding_slots_match_with_and_without_fusion() {
    let source = "\
fn sum(n: Int) -> Int {\n\
    var i: Int = 0\n\
    var total: Int = 0\n\
    while i < n {\n\
        let current = i\n\
        total = total + current\n\
        i = i + 1\n\
    }\n\
    return total\n\
}\n\
print(sum(5))";
    let mut outputs = Vec::new();
    for fuse in [false, true] {
        let program = runa::compile_with_fusion(source, fuse).unwrap();
        let mut output = Vec::new();
        run(&program, &mut output, 10_000).unwrap();
        outputs.push(output);
    }
    assert_eq!(outputs, [b"10\n".to_vec(), b"10\n".to_vec()]);
}

#[test]
fn resolved_function_ids_follow_declaration_order() {
    let source = "\
print(second(4))\n\
fn first(value: Int) -> Int { return value + 1 }\n\
fn second(value: Int) -> Int { return first(value) + 2 }\n\
print(first(2))";
    assert_eq!(execute(source).unwrap(), "7\n3\n");

    let capture = compile("let top_level = 1\nfn read() -> Int { return top_level }").unwrap_err();
    assert_eq!(capture.kind(), ErrorKind::Name);
}

#[test]
fn optional_local_type_annotations_match_inferred_types() {
    let source = "let count: Int = 3\nvar ready: Bool = true\nlet label: String = \"runa\"\nvar inferred = count\ninferred = inferred + 2\nprint(inferred)\nprint(ready)\nprint(label)";
    assert_eq!(execute(source).unwrap(), "5\ntrue\nruna\n");

    for (source, column) in [
        ("let count: Bool = 3", 19),
        ("var ready: String = false", 21),
        ("let label: Int = \"runa\"", 18),
    ] {
        let error = compile(source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Type);
        assert!(error.span().end > error.span().start);
        assert_eq!(error.position(), Position { line: 1, column });
    }

    assert_eq!(
        compile("let value: Number = 1").unwrap_err().kind(),
        ErrorKind::Syntax
    );
    assert_eq!(
        compile("let value: Int 1").unwrap_err().kind(),
        ErrorKind::Syntax
    );
}

#[test]
fn loops_break_continue_mutability_and_repetition() {
    let source = "var i = 0\nvar sum = 0\nwhile i < 6 {\n i = i + 1\n if i == 2 { continue }\n if i == 5 { break }\n let local = i\n sum = sum + local\n}\nprint(sum)";
    let program = compile(source).unwrap();
    for _ in 0..2 {
        let mut output = Vec::new();
        run(&program, &mut output, 1000).unwrap();
        assert_eq!(output, b"8\n");
    }
    assert!(compile("let x = 1\nx = 2").is_err());
}

#[test]
fn kind_span_type_short_circuit_and_utf8_span() {
    let error = compile("\nprint(missing)").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Name);
    assert_eq!(error.position(), Position { line: 2, column: 7 });
    assert_eq!(error.span().position, error.position());
    assert_eq!(error.span().start, 7);
    assert_eq!(error.span().end, 14);

    let syntax = compile("print(1 + )").unwrap_err();
    assert_eq!(syntax.kind(), ErrorKind::Syntax);
    assert!(syntax.span().end > syntax.span().start);

    let lexical_source = "print(\"é\\q\")";
    let lexical = compile(lexical_source).unwrap_err();
    assert_eq!(lexical.kind(), ErrorKind::Lexical);
    assert_eq!(lexical.position(), Position { line: 1, column: 7 });
    assert_eq!(lexical.span().start, 6);
    assert_eq!(lexical.span().end, 11);
    assert_eq!(
        &lexical_source.as_bytes()[lexical.span().start..lexical.span().end],
        b"\"\xc3\xa9\\q"
    );

    // Lexing stops at its first error before parsing begins.
    let first_error = compile("@\nprint(1 + )").unwrap_err();
    assert_eq!(first_error.kind(), ErrorKind::Lexical);
    assert_eq!(first_error.span().start, 0);
    assert_eq!(first_error.position(), Position { line: 1, column: 1 });

    let error = compile("if 1 { print(2) }").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Type);
    assert!(error.span().end > error.span().start);
    assert_eq!(error.span().start, 3);
    assert_eq!(error.span().end, 4);

    // Runtime errors currently carry a synthetic 0..0 span, not source offsets.
    let error = execute("print(1 / 0)").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Runtime);
    assert_eq!(error.position(), Position { line: 1, column: 9 });
    assert_eq!(error.span().start, 0);
    assert_eq!(error.span().end, 0);

    // Semantic errors carry a real source span, unlike VM-generated sentinels.
    let semantic = compile("if 1 { print(2) }").unwrap_err();
    assert_eq!(semantic.kind(), ErrorKind::Type);
    assert_eq!((semantic.span().start, semantic.span().end), (3, 4));
    assert_eq!(semantic.position(), Position { line: 1, column: 4 });

    // A statically invalid right operand is rejected even when execution short-circuits.
    let short_circuit_type = compile("print(false && 1)").unwrap_err();
    assert_eq!(short_circuit_type.kind(), ErrorKind::Type);
}

#[test]
fn instruction_budget_stops_infinite_loop() {
    let program = compile("while true { }").unwrap();
    let error = run(&program, &mut Vec::new(), 20).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.span().start, 0);
    assert_eq!(error.span().end, 0);
    assert_eq!(error.position(), Position { line: 1, column: 1 });
}

#[test]
fn functions_call_return_and_isolate_locals() {
    let source = "\
fn add(a: Int, b: Int) -> Int {\n\
    return a + b\n\
}\n\
fn double(x: Int) -> Int {\n\
    return add(x, x)\n\
}\n\
let total = double(21)\n\
print(total)\n\
print(add(1, 2))";
    assert_eq!(execute(source).unwrap(), "42\n3\n");
}

#[test]
fn functions_support_forward_calls_and_recursion() {
    let source = "\
fn main_entry() -> Int {\n\
    return factorial(5)\n\
}\n\
fn factorial(n: Int) -> Int {\n\
    if n < 2 {\n\
        return 1\n\
    }\n\
    return n * factorial(n - 1)\n\
}\n\
print(main_entry())";
    assert_eq!(execute(source).unwrap(), "120\n");
}

#[test]
fn function_locals_do_not_leak_to_caller() {
    let source = "\
fn compute(x: Int) -> Int {\n\
    var acc = x\n\
    acc = acc + 1\n\
    return acc\n\
}\n\
var acc = 100\n\
print(compute(5))\n\
print(acc)";
    assert_eq!(execute(source).unwrap(), "6\n100\n");
}

#[test]
fn sequential_return_after_partial_branch_is_proven_and_executes() {
    let program = compile(
        "fn f(flag: Bool) -> Int {\nif flag { return 1 }\nreturn 2\n}\nprint(f(true))\nprint(f(false))",
    )
    .unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 50).unwrap();
    assert_eq!(output, b"1\n2\n");
}

#[test]
fn both_if_branches_return_without_invalid_jump_or_unreachable_code() {
    let source = "let marker: [Int] = [0]\nfn choose(flag: Bool) -> Int {\nif flag { return 1 } else { return -1 }\n}\nprint(choose(true))\nprint(choose(false))";
    for fuse in [false, true] {
        let program = runa::compile_with_fusion(source, fuse).unwrap();
        let decoded = runa::Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
        for program in [&program, &decoded] {
            let mut output = Vec::new();
            run(program, &mut output, 50).unwrap();
            assert_eq!(output, b"1\n-1\n");
        }
    }
}

#[test]
fn terminating_while_body_does_not_emit_unreachable_v2_back_edge() {
    let source = "let marker: [Int] = [0]\nfn choose(flag: Bool) -> Int {\nwhile flag { return 1 }\nreturn 2\n}\nprint(choose(true))\nprint(choose(false))";
    let program = compile(source).unwrap();
    let decoded = runa::Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
    for program in [&program, &decoded] {
        let mut output = Vec::new();
        run(program, &mut output, 50).unwrap();
        assert_eq!(output, b"1\n2\n");
    }
}

#[test]
fn terminating_if_branches_do_not_emit_unreachable_v2_code() {
    let source = "let marker: [Int] = [0]\nfn choose(flag: Bool) -> Int {\nvar i = 0\nwhile i < 1 {\nif flag { return 1 } else { break }\n}\nreturn 2\n}\nprint(choose(true))\nprint(choose(false))";
    let program = compile(source).unwrap();
    let decoded = runa::Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
    for program in [&program, &decoded] {
        let mut output = Vec::new();
        run(program, &mut output, 50).unwrap();
        assert_eq!(output, b"1\n2\n");
    }
}

#[test]
fn function_type_and_arity_errors_are_static() {
    let arity = compile("fn f(a: Int) -> Int { return a }\nprint(f())").unwrap_err();
    assert_eq!(arity.kind(), ErrorKind::Type);
    let arg_type = compile("fn f(a: Int) -> Int { return a }\nprint(f(true))").unwrap_err();
    assert_eq!(arg_type.kind(), ErrorKind::Type);
    let ret_type = compile("fn f() -> Bool { return 1 }").unwrap_err();
    assert_eq!(ret_type.kind(), ErrorKind::Type);
    let no_return = compile("fn f() -> Int { let x = 1 }").unwrap_err();
    assert_eq!(no_return.kind(), ErrorKind::Type);
    let partial_return = compile("fn f(flag: Bool) -> Int { if flag { return 1 } }").unwrap_err();
    assert_eq!(partial_return.kind(), ErrorKind::Type);
    let loop_does_not_prove_return =
        compile("fn f() -> Int { while true { return 1 } }").unwrap_err();
    assert_eq!(loop_does_not_prove_return.kind(), ErrorKind::Type);
    let top_return = compile("return 1").unwrap_err();
    assert_eq!(top_return.kind(), ErrorKind::Compile);
}

#[test]
fn deep_recursion_reports_resource_error() {
    let program = compile("fn down(n: Int) -> Int { return down(n + 1) }\nprint(down(0))").unwrap();
    let error = run(&program, &mut Vec::new(), 100_000_000).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert!(error.message.contains("call stack"));
}

#[test]
fn output_failure_is_reported_as_host_io_at_print_position() {
    let program = compile("\nprint(1)").unwrap();
    let error = run(&program, &mut FailingWriter, 100).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::HostIo);
    assert_eq!(error.position, Position { line: 2, column: 1 });
}

#[test]
fn instruction_budget_error_uses_current_instruction_position() {
    let program = compile("\nprint(1)").unwrap();
    let error = run(&program, &mut Vec::new(), 1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position, Position { line: 2, column: 1 });
}

#[test]
fn condition_branch_budget_error_uses_condition_position() {
    let program = compile("\nif true { }").unwrap();
    let error = run(&program, &mut Vec::new(), 1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 2, column: 1 });
}

#[test]
fn short_circuit_budget_error_uses_operator_position() {
    let program = compile("\nprint(true && true)").unwrap();
    let error = run(&program, &mut Vec::new(), 2).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(
        error.position(),
        Position {
            line: 2,
            column: 12
        }
    );
}

#[test]
fn string_concatenation_via_operator_and_native() {
    // `+` on strings and `concat` are the same operation: one is syntax, the
    // other the underlying native, and neither may widen to other types.
    assert_eq!(execute("print(\"a\" + \"b\")").unwrap(), "ab\n");
    assert_eq!(execute("print(concat(\"a\", \"b\"))").unwrap(), "ab\n");
    assert_eq!(
        execute("let greeting = \"runa\"\nprint(greeting + \"!\")").unwrap(),
        "runa!\n"
    );
    assert_eq!(execute("print(\"n=\" + toString(4))").unwrap(), "n=4\n");
}

#[test]
fn string_concatenation_rejects_mixed_operands() {
    for (source, message) in [
        ("print(\"a\" + 1)", "invalid binary operands"),
        ("print(1 + \"a\")", "invalid binary operands"),
        ("print(\"a\" + true)", "invalid binary operands"),
        ("print(concat(\"a\", 1))", "type mismatch"),
    ] {
        let error = compile(source).unwrap_err();
        assert!(error.message.contains(message), "{source}: {error}");
    }
}
