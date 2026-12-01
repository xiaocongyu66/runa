use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        usage();
        return ExitCode::from(2);
    };
    if command != "run" {
        usage();
        return ExitCode::from(2);
    }
    let Some(path) = args.next() else {
        eprintln!("usage: runa run <file.rua>");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprintln!("usage: runa run <file.rua>");
        return ExitCode::from(2);
    }
    if !path.ends_with(".rua") {
        eprintln!("Runa source files must use the .rua extension");
        return ExitCode::from(2);
    }
    let program = match runa::compile_file(&path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "{path}:{}:{}: {:?}: {}",
                e.position.line,
                e.position.column,
                e.kind(),
                e.message
            );
            return ExitCode::FAILURE;
        }
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match runa::run(&program, &mut out, 100_000_000) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "{path}:{}:{}: {:?}: {}",
                e.position.line,
                e.position.column,
                e.kind(),
                e.message
            );
            ExitCode::FAILURE
        }
    }
}
fn usage() {
    eprintln!("usage: runa run <file.rua>");
}
