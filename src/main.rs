use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        usage();
        return ExitCode::from(2);
    };
    let paths = match command.as_str() {
        "run" | "check" => {
            let Some(path) = args.next() else {
                usage();
                return ExitCode::from(2);
            };
            if args.next().is_some() {
                usage();
                return ExitCode::from(2);
            }
            if command == "check" || path.ends_with(".rua") {
                if !path.ends_with(".rua") {
                    eprintln!("Runa source files must use the .rua extension");
                    return ExitCode::from(2);
                }
            } else if !path.ends_with(".ruac") {
                eprintln!("Runa run input files must use the .rua or .ruac extension");
                return ExitCode::from(2);
            }
            (command, path, None)
        }
        "compile" => {
            let (Some(input), Some(output)) = (args.next(), args.next()) else {
                usage();
                return ExitCode::from(2);
            };
            if args.next().is_some() {
                usage();
                return ExitCode::from(2);
            }
            if !input.ends_with(".rua") || !output.ends_with(".ruac") {
                eprintln!("runa compile requires <input.rua> and <output.ruac>");
                return ExitCode::from(2);
            }
            (command, input, Some(output))
        }
        _ => {
            usage();
            return ExitCode::from(2);
        }
    };

    let (command, path, output_path) = paths;
    let program = if command == "compile" {
        match runa::compile_file(&path) {
            Ok(program) => program,
            Err(error) => return report_error(&path, error),
        }
    } else if path.ends_with(".ruac") {
        match fs::read(&path) {
            Ok(bytes) => match runa::Program::from_bytes(&bytes) {
                Ok(program) => program,
                Err(error) => return report_error(&path, error),
            },
            Err(error) => {
                eprintln!("{path}: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        match runa::compile_file(&path) {
            Ok(program) => program,
            Err(error) => return report_error(&path, error),
        }
    };

    if command == "check" {
        return ExitCode::SUCCESS;
    }
    if command == "compile" {
        let bytes = match program.to_bytes() {
            Ok(bytes) => bytes,
            Err(error) => return report_error(&path, error),
        };
        let output_path = output_path.unwrap();
        return match fs::write(&output_path, bytes) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{output_path}: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match runa::run(&program, &mut out, 100_000_000) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report_error(&path, error),
    }
}

fn report_error(path: &str, error: runa::Error) -> ExitCode {
    eprintln!(
        "{path}:{}:{}: {:?}: {}",
        error.position.line,
        error.position.column,
        error.kind(),
        error.message
    );
    ExitCode::FAILURE
}

fn usage() {
    eprintln!(
        "usage: runa <run|check> <file.rua|file.ruac> | runa compile <input.rua> <output.ruac>"
    );
}
