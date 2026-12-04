#[allow(dead_code)]
mod common;

use std::{fs, path::Path, process::Command};

#[test]
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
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
#[cfg_attr(miri, ignore)]
fn cli_main_ok_and_err_have_distinct_exit_behavior() {
    let dir = std::env::temp_dir().join(format!(
        "runa-result-cli-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.rua");
    let bytecode = dir.join("main.ruac");
    fs::write(
        &source,
        "fn main() -> Result<Int, String> { print(\"ready\")\nreturn Ok(0) }",
    )
    .unwrap();
    let compiled = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("compile")
        .arg(&source)
        .arg(&bytecode)
        .output()
        .unwrap();
    assert_eq!(compiled.status.code(), Some(0));
    for path in [&source, &bytecode] {
        let output = Command::new(env!("CARGO_BIN_EXE_runa"))
            .arg("run")
            .arg(path)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stdout, b"ready\n");
        assert!(output.stderr.is_empty());
    }

    fs::write(
        &source,
        "fn main() -> Result<Int, String> { return Err(\"bad\") }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_runa"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Runtime: Err(bad)"));
    fs::remove_dir_all(dir).unwrap();
}
#[test]
#[cfg_attr(miri, ignore)]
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
