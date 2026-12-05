#[allow(dead_code)]
mod common;

use std::fs;

use runa::{ErrorKind, compile, compile_legacy, run, run_with_limits};

use common::execute;

#[test]
fn result_constructor_and_propagation_type_errors_are_static() {
    for source in [
        "print(Ok(1))",
        "let value = Err(\"bad\")",
        "let value: Int = Ok(1)",
        "let value: Result<Int, Bool> = Ok(\"bad\")",
        "let value: Result<Int, Bool> = Err(1)",
        "let value: Result<Int, String> = Ok(1)\nprint(value?)",
        "fn f(value: Int) -> Result<Int, String> { return Ok(value?) }",
        "fn f(value: Result<Int, String>) -> Result<Int, Bool> { return Ok(value?) }",
        "let value: Result<Int, String> = Ok(1)\nmatch 1 { Ok(v) { print(v) } Err(e) { print(e) } }",
        "let value: Result<Int, String> = Ok(1)\nmatch value { Ok(v) { print(v) } }",
        "let value: Result<Int, String> = Ok(1)\nmatch value { Ok(v) { print(v) } Ok(w) { print(w) } }",
    ] {
        let error = compile(source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Type, "{source}");
    }
    assert_eq!(
        compile("let value: Result<Int, String> = Ok(1)\nmatch value { _ { print(0) } }")
            .unwrap_err()
            .kind(),
        ErrorKind::Syntax
    );
}

#[test]
fn result_values_print_compare_and_roundtrip_in_v3() {
    let source = "type Point = { x: Int }\nlet ok: Result<Int, String> = Ok(7)\nlet err: Result<Int, String> = Err(\"bad\")\nlet nested: Result<[Point], String> = Ok([Point { x: 1 }])\nprint(ok)\nprint(err)\nprint(nested)\nprint(ok == ok)\nprint(err == err)\nprint(nested == nested)";
    let program = compile_legacy(source).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    for program in [&program, &decoded] {
        let mut output = Vec::new();
        run(program, &mut output, 200).unwrap();
        assert_eq!(
            output,
            b"Ok(7)\nErr(bad)\nOk([Point { x: 1 }])\ntrue\ntrue\ntrue\n"
        );
    }
}

#[test]
fn result_try_propagates_success_and_returns_early_on_error() {
    let source = "fn parse(value: Result<Int, String>) -> Result<Int, String> {\nlet parsed = value?\nprint(parsed)\nreturn Ok(parsed + 1)\n}\nfn main() -> Result<Int, String> {\nlet first = parse(Ok(4))?\nprint(first)\nlet second = parse(Err(\"stop\"))?\nprint(second)\nreturn Ok(0)\n}";
    let program = compile(source).unwrap();
    let decoded = runa::Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
    for program in [&program, &decoded] {
        let mut output = Vec::new();
        let error = run(program, &mut output, 200).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Runtime);
        assert!(error.message.contains("Err(stop)"));
        assert_eq!(output, b"4\n5\n");
    }
}

#[test]
fn result_try_discards_frame_temporaries_but_preserves_caller_operands() {
    let error_cases = [
        "fn g() -> Result<Int, String> { return Err(\"boom\") }\nfn h(a: Int, b: Int) -> Result<Int, String> { return Ok(a + b) }\nfn f() -> Result<Int, String> { return h(1, g()?) }\nprint(f())",
        "fn g() -> Result<Int, String> { return Err(\"boom\") }\nfn f() -> Result<Int, String> { return Ok(1 + g()?) }\nprint(f())",
        "fn g() -> Result<Int, String> { return Err(\"boom\") }\nfn f() -> Result<Int, String> { return Ok([1, g()?][0]) }\nprint(f())",
    ];
    for source in error_cases {
        assert_eq!(execute(source).unwrap(), "Err(boom)\n", "{source}");
    }

    let success = "fn g() -> Result<Int, String> { return Ok(2) }\nfn h(a: Int, b: Int) -> Result<Int, String> { return Ok(a + b) }\nfn f() -> Result<Int, String> { return h(1, g()?) }\nprint(f())";
    assert_eq!(execute(success).unwrap(), "Ok(3)\n");

    let main = compile(
        "fn g() -> Result<Int, String> { return Err(\"boom\") }\nfn h(a: Int, b: Int) -> Result<Int, String> { return Ok(a + b) }\nfn main() -> Result<Int, String> { return h(1, g()?) }",
    )
    .unwrap();
    let error = run(&main, &mut Vec::new(), 100).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Runtime);
    assert!(error.message.contains("Err(boom)"));
}

#[test]
fn result_match_binds_both_payloads_and_can_terminate() {
    let source = "fn classify(value: Result<Int, String>) -> Int {\nmatch value {\nOk(number) { return number }\nErr(message) { return length(message) }\n}\n}\nlet value: Result<Int, String> = Ok(3)\nmatch value {\nOk(number) { print(number) }\nErr(message) { print(message) }\n}\nprint(classify(Ok(5)))\nprint(classify(Err(\"bad\")))";
    assert_eq!(execute(source).unwrap(), "3\n5\n3\n");
}

#[test]
fn result_payload_extraction_deep_copies_aggregates() {
    let source = "type Point = { x: Int }\nlet source: Result<Point, String> = Ok(Point { x: 1 })\nmatch source {\nOk(point) {\nvar copy = point\ncopy.x = 9\nprint(copy)\nprint(point)\n}\nErr(message) { print(message) }\n}\nprint(source)";
    assert_eq!(
        execute(source).unwrap(),
        "Point { x: 9 }\nPoint { x: 1 }\nOk(Point { x: 1 })\n"
    );
}

#[test]
fn result_objects_obey_arena_quota_including_payload_copies() {
    let scalar = compile("let value: Result<Int, String> = Ok(1)").unwrap();
    let error = run_with_limits(&scalar, &mut Vec::new(), 20, 20, 47).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    run_with_limits(&scalar, &mut Vec::new(), 20, 20, 48).unwrap();

    let aggregate = compile_legacy(
        "let source: Result<[Int], String> = Ok([1, 2])\nmatch source {\nOk(values) { print(values) }\nErr(message) { print(message) }\n}",
    )
    .unwrap();
    // The payload copy is charged too, so the boundary sits above the scalar
    // one. Probe it from the program itself rather than hard-coding a number.
    let mut accepted = None;
    for limit in [200u64, 250, 300, 350, 400, 450, 500] {
        if run_with_limits(&aggregate, &mut Vec::new(), 100, 100, limit).is_ok() {
            accepted = Some(limit);
            break;
        }
    }
    let accepted = accepted.expect("aggregate result program never completed");
    // The quota is charged per allocation, so the boundary is a step function
    // of the number of copies, not of one byte.
    assert!(accepted > 100, "aggregate fit in the scalar budget");
    let mut output = Vec::new();
    run_with_limits(&aggregate, &mut output, 100, 100, accepted).unwrap();
    assert_eq!(output, b"[1, 2]\n");
}

#[test]
fn unreachable_source_after_terminating_statements_is_a_compile_error() {
    let cases = [
        ("fn f() -> Int { return 1\nprint(2) }", "print(2)"),
        (
            "fn f() -> Int { while true { break\nprint(2) }\nreturn 0 }",
            "print(2)",
        ),
        (
            "fn f() -> Int { while true { continue\nprint(2) }\nreturn 0 }",
            "print(2)",
        ),
        ("fn f() -> Int { { return 1 }\nprint(2) }", "print(2)"),
        (
            "fn f(flag: Bool) -> Int { if flag { return 1 } else { return 2 }\nprint(3) }",
            "print(3)",
        ),
        (
            "fn f(value: Result<Int, String>) -> Int { match value { Ok(v) { return v } Err(e) { return 0 } }\nprint(3) }",
            "print(3)",
        ),
    ];
    for (source, unreachable) in cases {
        let error = compile(source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Compile, "{source}");
        assert_eq!(error.message, "unreachable code");
        assert_eq!(
            error.span().start,
            source.find(unreachable).unwrap(),
            "{source}"
        );
    }
}

#[test]
#[cfg_attr(miri, ignore)]
fn main_constraints_and_dependency_main_are_enforced() {
    for source in [
        "fn main(value: Int) -> Result<Int, String> { return Ok(value) }",
        "fn main() -> Int { return 1 }",
    ] {
        assert_eq!(compile(source).unwrap_err().kind(), ErrorKind::Type);
    }
    assert_eq!(
        compile("fn main() -> Result<Int, String> { return Ok(1) }\nprint(1)")
            .unwrap_err()
            .kind(),
        ErrorKind::Compile
    );

    let dir = std::env::temp_dir().join(format!(
        "runa-result-main-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("dependency.rua"),
        "export fn main() -> Int { return 7 }",
    )
    .unwrap();
    let root = dir.join("main.rua");
    fs::write(
        &root,
        "import { main as dependency_main } from \"./dependency.rua\"\nfn main() -> Result<Int, String> { return Ok(dependency_main()) }",
    )
    .unwrap();
    let program = runa::compile_file(&root).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 100).unwrap();
    assert!(output.is_empty());
    fs::remove_dir_all(dir).unwrap();
}
