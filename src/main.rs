use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        usage();
        return ExitCode::from(2);
    };
    if command != "run" && command != "check" {
        usage();
        return ExitCode::from(2);
    }
    let Some(path) = args.next() else {
        usage();
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        usage();
        return ExitCode::from(2);
    }
    if !path.ends_with(".rua") {
        eprintln!("Runa source files must use the .rua extension");
        return ExitCode::from(2);
    }
    let program = match runa::compile_file(&path) {
        Ok(program) => program,
        Err(error) => {
            eprintln!(
                "{path}:{}:{}: {:?}: {}",
                error.position.line,
                error.position.column,
                error.kind(),
                error.message
            );
            return ExitCode::FAILURE;
        }
    };
    if command == "check" {
        return ExitCode::SUCCESS;
    }
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match runa::run(&program, &mut out, 100_000_000) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{path}:{}:{}: {:?}: {}",
                error.position.line,
                error.position.column,
                error.kind(),
                error.message
            );
            ExitCode::FAILURE
        }
    }
}
fn usage() {
    eprintln!("usage: runa <run|check> <file.rua>");
}
