use std::{fs, path::Path, process::Command};

use runa::{ErrorKind, Position, compile, run};

fn execute(source: &str) -> Result<String, runa::Error> {
    let program = compile(source)?;
    let mut output = Vec::new();
    run(&program, &mut output, 100_000)?;
    Ok(String::from_utf8(output).expect("language output is UTF-8"))
}

#[test]
fn versioned_bytecode_roundtrip_and_rejects_malformed_input() {
    let source = "fn add(x: Int) -> Int { return x + 1 }\nprint(add(4))";
    for fuse in [false, true] {
        let program = runa::compile_with_fusion(source, fuse).unwrap();
        let bytes = program.to_bytes().unwrap();
        let decoded = runa::Program::from_bytes(&bytes).unwrap();
        let mut original_output = Vec::new();
        let mut decoded_output = Vec::new();
        run(&program, &mut original_output, 1000).unwrap();
        run(&decoded, &mut decoded_output, 1000).unwrap();
        assert_eq!(decoded_output, original_output);
    }

    let program = compile("print(true)").unwrap();
    let bytes = program.to_bytes().unwrap();
    for invalid in [
        &bytes[..bytes.len() - 1],
        &[bytes.as_slice(), &[0]].concat(),
    ] {
        assert!(runa::Program::from_bytes(invalid).is_err());
    }
    let mut invalid_magic = bytes.clone();
    invalid_magic[0] ^= 1;
    assert!(runa::Program::from_bytes(&invalid_magic).is_err());
    let mut invalid_version = bytes.clone();
    invalid_version[4] = 2;
    assert!(runa::Program::from_bytes(&invalid_version).is_err());
    let mut invalid_opcode = bytes.clone();
    invalid_opcode[38] = 255;
    assert!(runa::Program::from_bytes(&invalid_opcode).is_err());
    let mut invalid_bool = bytes.clone();
    invalid_bool[39] = 2;
    assert!(runa::Program::from_bytes(&invalid_bool).is_err());
    let mut invalid_position = bytes;
    invalid_position[41..49].copy_from_slice(&1_000_001u64.to_le_bytes());
    assert!(runa::Program::from_bytes(&invalid_position).is_err());

    let string_program = compile("print(\"é\")").unwrap();
    let mut invalid_utf8 = string_program.to_bytes().unwrap();
    let string_offset = invalid_utf8.len() - 2;
    invalid_utf8[string_offset] = 0xff;
    assert!(runa::Program::from_bytes(&invalid_utf8).is_err());

    let count_offset = 6;
    let mut excessive_count = program.to_bytes().unwrap();
    excessive_count[count_offset..count_offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(runa::Program::from_bytes(&excessive_count).is_err());
}

#[test]
fn bytecode_roundtrip_preserves_runtime_error_position() {
    let program = compile("\nprint(1 / 0)").unwrap();
    let bytes = program.to_bytes().unwrap();
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    let original_error = run(&program, &mut Vec::new(), 100).unwrap_err();
    let decoded_error = run(&decoded, &mut Vec::new(), 100).unwrap_err();
    assert_eq!(original_error.kind(), decoded_error.kind());
    assert_eq!(original_error.position(), decoded_error.position());
}

#[test]
fn vm_value_slot_budget_checks_initial_locals_calls_and_operand_growth() {
    let program = compile("let first = 1\nlet second = 2\nprint(first + second)").unwrap();
    let mut output = Vec::new();
    runa::run_with_value_slot_limit(&program, &mut output, 100, 4).unwrap();
    assert_eq!(output, b"3\n");
    let error = runa::run_with_value_slot_limit(&program, &mut Vec::new(), 100, 3).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 1, column: 1 });

    let expression = compile("print(1 + 2)").unwrap();
    let error = runa::run_with_value_slot_limit(&expression, &mut Vec::new(), 100, 1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 1, column: 1 });
    let mut output = Vec::new();
    runa::run_with_value_slot_limit(&expression, &mut output, 100, 2).unwrap();
    assert_eq!(output, b"3\n");

    let function = compile(
        "fn add(a: Int, b: Int) -> Int { let temp = a; return temp + b }\nprint(add(2, 3))",
    )
    .unwrap();
    let error = runa::run_with_value_slot_limit(&function, &mut Vec::new(), 100, 2).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.position(), Position { line: 2, column: 7 });
    let mut output = Vec::new();
    runa::run_with_value_slot_limit(&function, &mut output, 100, 5).unwrap();
    assert_eq!(output, b"5\n");

    let mut output = Vec::new();
    runa::run_with_value_slot_limit(&function, &mut output, 100, 5).unwrap();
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

    for source in [
        "let count: Bool = 3",
        "var ready: String = false",
        "let label: Int = \"runa\"",
    ] {
        let error = compile(source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Type);
        assert!(error.span().end > error.span().start);
        assert_eq!(error.position(), Position { line: 1, column: 1 });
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
fn function_type_and_arity_errors_are_static() {
    let arity = compile("fn f(a: Int) -> Int { return a }\nprint(f())").unwrap_err();
    assert_eq!(arity.kind(), ErrorKind::Type);
    let arg_type = compile("fn f(a: Int) -> Int { return a }\nprint(f(true))").unwrap_err();
    assert_eq!(arg_type.kind(), ErrorKind::Type);
    let ret_type = compile("fn f() -> Bool { return 1 }").unwrap_err();
    assert_eq!(ret_type.kind(), ErrorKind::Type);
    let no_return = compile("fn f() -> Int { let x = 1 }").unwrap_err();
    assert_eq!(no_return.kind(), ErrorKind::Type);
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

struct FailingWriter;
impl std::io::Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("boom"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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
fn cli_check_compiles_without_running_and_rejects_invalid_input() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!(
        "runa-check-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("check.rua");
    fs::write(&path, "print(\"must not run\")").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("check")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());

    fs::write(&path, "print(missing)").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("check")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .starts_with(&format!("{}:1:7: Name:", path.display()))
    );

    for arguments in [vec!["check"], vec!["check", "a.rua", "extra"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_runa"))
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains(
            "usage: runa <run|check> <file.rua|file.ruac> | runa compile <input.rua> <output.ruac>"
        ));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("check")
        .arg(root.join("Cargo.toml"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains(".rua extension"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_compiles_and_runs_versioned_bytecode() {
    let dir = std::env::temp_dir().join(format!(
        "runa-bytecode-cli-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.rua");
    let bytecode = dir.join("main.ruac");
    fs::write(&source, "print(40 + 2)").unwrap();

    let compiled = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("compile")
        .arg(&source)
        .arg(&bytecode)
        .output()
        .unwrap();
    assert_eq!(compiled.status.code(), Some(0));
    assert!(compiled.stdout.is_empty());
    assert!(compiled.stderr.is_empty());

    let source_run = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    let bytecode_run = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(&bytecode)
        .output()
        .unwrap();
    assert_eq!(source_run.status.code(), Some(0));
    assert_eq!(bytecode_run.status.code(), Some(0));
    assert_eq!(bytecode_run.stdout, source_run.stdout);
    assert!(bytecode_run.stderr.is_empty());

    fs::write(&bytecode, b"not bytecode").unwrap();
    let invalid = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(&bytecode)
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(1));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid bytecode magic"));

    for arguments in [
        vec!["compile"],
        vec!["compile", "a.rua", "b.ruac", "extra"],
        vec!["compile", "a.txt", "b.ruac"],
        vec!["compile", "a.rua", "b.rua"],
        vec!["check", "a.ruac"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_runa"))
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_runs_example_and_rejects_non_runa_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(root.join("examples/hello.rua"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"Runa\nhello\nRuna\n");
    assert!(output.stderr.is_empty());

    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(root.join("Cargo.toml"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains(".rua or .ruac extension"));
}

#[test]
fn file_modules_link_named_exports_and_aliases() {
    let dir = std::env::temp_dir().join(format!(
        "runa-modules-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let lib = dir.join("math.rua");
    let root = dir.join("main.rua");
    fs::write(&lib, "fn hidden(x: Int) -> Int { return x }\nexport fn add_one(x: Int) -> Int { return hidden(x) + 1 }").unwrap();
    fs::write(
        &root,
        "import { add_one as inc } from \"./math.rua\"\nprint(inc(41))",
    )
    .unwrap();

    let program = runa::compile_file(&root).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 1000).unwrap();
    assert_eq!(output, b"42\n");

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn file_module_diagnostics_include_importing_file_path_and_span() {
    let dir = std::env::temp_dir().join(format!(
        "runa-module-diagnostic-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let root = dir.join("main.rua");
    let dep = dir.join("dep.rua");
    fs::write(&dep, "export fn f() -> Int { return 1 }").unwrap();
    fs::write(&root, "\nimport { f } from \"./dep.rua\"\nprint(f())").unwrap();
    let program = runa::compile_file(&root).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 1000).unwrap();
    assert_eq!(output, b"1\n");

    fs::write(
        &dep,
        "export fn f() -> Int { if true { return unknown }\nreturn 1 }",
    )
    .unwrap();
    let error = runa::compile_file(&root).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Name);
    assert_eq!(
        error.position(),
        Position {
            line: 1,
            column: 41
        }
    );
    assert!(error.message.contains("dep.rua"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn file_modules_share_diamond_dependency_and_cli_runs_entry() {
    let dir = std::env::temp_dir().join(format!(
        "runa-module-diamond-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let root = dir.join("main.rua");
    fs::write(
        dir.join("shared.rua"),
        "export fn value() -> Int { return 7 }",
    )
    .unwrap();
    fs::write(
        dir.join("left.rua"),
        "import { value } from \"./shared.rua\"\nexport fn left() -> Int { return value() }",
    )
    .unwrap();
    fs::write(
        dir.join("right.rua"),
        "import { value } from \"./shared.rua\"\nexport fn right() -> Int { return value() }",
    )
    .unwrap();
    fs::write(&root, "import { left } from \"./left.rua\"\nimport { right } from \"./right.rua\"\nprint(left() + right())").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"14\n");

    let bytecode = dir.join("main.ruac");
    let compiled = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("compile")
        .arg(&root)
        .arg(&bytecode)
        .output()
        .unwrap();
    assert_eq!(compiled.status.code(), Some(0));
    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(&bytecode)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"14\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn string_compilation_rejects_file_imports() {
    let error = compile("import { value } from \"./lib.rua\"").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Compile);
    assert!(error.message.contains("file-based compilation"));
}

#[test]
fn file_modules_reject_cycles_and_private_imports() {
    let dir = std::env::temp_dir().join(format!(
        "runa-module-errors-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let root = dir.join("main.rua");
    let dep = dir.join("dep.rua");
    fs::write(&root, "import { f } from \"./dep.rua\"\nprint(f())").unwrap();
    fs::write(&dep, "export fn f() -> Int { return 1 }").unwrap();
    fs::write(&root, "import { f } from \"./dep.rua\"\nprint(f())").unwrap();
    fs::write(
        &dep,
        "import { f } from \"./main.rua\"\nexport fn f() -> Int { return 1 }",
    )
    .unwrap();
    let cycle = runa::compile_file(&root).unwrap_err();
    assert_eq!(cycle.kind(), ErrorKind::Compile);
    assert!(cycle.message.contains("module cycle"));

    fs::write(&dep, "fn f() -> Int { return 1 }").unwrap();
    let private = runa::compile_file(&root).unwrap_err();
    assert_eq!(private.kind(), ErrorKind::Name);
    assert!(private.message.contains("does not export"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_reports_source_diagnostics_and_failure_status() {
    let dir = std::env::temp_dir().join(format!(
        "runa-cli-test-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("invalid.rua");
    let cases = [
        ("\nprint(1 + )", "2:11: Syntax:"),
        ("\nprint(missing)", "2:7: Name:"),
    ];
    let outputs = cases.map(|(source, diagnostic)| {
        fs::write(&path, source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_runa"))
            .arg("run")
            .arg(&path)
            .output();
        (output, diagnostic)
    });
    fs::remove_file(&path).unwrap();
    fs::remove_dir(&dir).unwrap();

    for (output, diagnostic) in outputs {
        let output = output.unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(
            stderr.starts_with(&format!("{}:{diagnostic}", path.display())),
            "unexpected diagnostic: {stderr}"
        );
    }
}
