#[allow(dead_code)]
mod common;

use std::{fs, process::Command};

use runa::{ErrorKind, Position, compile, run};

#[test]
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
fn file_modules_link_own_functions_and_roundtrip_v8() {
    let dir = std::env::temp_dir().join(format!(
        "runa-module-own-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let dep = dir.join("own.rua");
    let root = dir.join("main.rua");
    fs::write(
        &dep,
        "export fn first(own values: [Int]) -> Int { return values[0] }",
    )
    .unwrap();
    fs::write(
        &root,
        "import { first } from \"./own.rua\"\nlet own values = [7, 8]\nprint(first(values))",
    )
    .unwrap();

    let program = runa::compile_file(&root).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    let mut output = Vec::new();
    run(&decoded, &mut output, 1_000).unwrap();
    assert_eq!(output, b"7\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
fn file_modules_link_function_values_and_closure_factories() {
    let dir = std::env::temp_dir().join(format!(
        "runa-module-closures-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let dep = dir.join("dep.rua");
    let root = dir.join("main.rua");
    fs::write(
        &dep,
        "export fn helper(x: Int) -> Int { return x + 1 }\nexport fn make_adder(x: Int) -> fn(Int) -> Int { return fn(y: Int) -> Int { return x + y } }\nexport fn get_helper() -> fn(Int) -> Int { return helper }",
    )
    .unwrap();
    fs::write(
        &root,
        "import { helper, make_adder, get_helper } from \"./dep.rua\"\nlet f = helper\nlet add = make_adder(5)\nlet g = get_helper()\nprint(f(1))\nprint(add(3))\nprint(g(2))",
    )
    .unwrap();

    let program = runa::compile_file(&root).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    let mut output = Vec::new();
    runa::run(&decoded, &mut output, 10_000).unwrap();
    assert_eq!(output, b"2\n8\n3\n");
    fs::remove_dir_all(dir).unwrap();
}
