mod bytecode;
mod bytecode_verify;
mod compiler;
mod lexer;
mod loader;
mod parser;
mod semantic;
mod vm;

use std::fmt;
use std::io::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

/// A half-open byte range in the source, with its starting display position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub position: Position,
}

/// Broad category for a compilation or execution failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Lexical,
    Syntax,
    Name,
    Type,
    Compile,
    Runtime,
    Resource,
    HostIo,
    Other,
}

#[derive(Debug)]
pub struct Error {
    pub position: Position,
    pub message: String,
    kind: ErrorKind,
    span: Span,
}

impl Error {
    pub fn new(kind: ErrorKind, span: Span, message: impl Into<String>) -> Self {
        Self {
            position: span.position,
            message: message.into(),
            kind,
            span,
        }
    }

    pub fn at(kind: ErrorKind, position: Position, message: impl Into<String>) -> Self {
        Self::new(
            kind,
            Span {
                start: 0,
                end: 0,
                position,
            },
            message,
        )
    }

    pub fn at_span(kind: ErrorKind, span: Span, message: impl Into<String>) -> Self {
        Self::new(kind, span, message)
    }

    pub fn position(&self) -> Position {
        self.position
    }

    pub fn span(&self) -> Span {
        self.span
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: {}",
            self.position.line, self.position.column, self.message
        )
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub struct Program {
    code: Vec<vm::Instruction>,
    constants: Vec<String>,
    locals: usize,
    functions: Vec<FunctionInfo>,
}

impl Program {
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        bytecode::encode(self)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        bytecode::decode(bytes)
    }

    fn verify(&self) -> Result<(), Error> {
        crate::bytecode_verify::verify(
            &self.code.iter().map(vm::verify_op).collect::<Vec<_>>(),
            self.constants.len(),
            self.locals,
            &self.functions,
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FunctionInfo {
    pub id: usize,
    pub entry: usize,
    pub end: usize,
    pub params: usize,
    pub locals: usize,
}

pub fn compile(source: &str) -> Result<Program, Error> {
    let tokens = lexer::scan(source)?;
    let statements = parser::parse(tokens)?;
    let resolved = semantic::check(&statements)?;
    compiler::compile(statements, resolved, true)
}

pub fn compile_file(path: impl AsRef<std::path::Path>) -> Result<Program, Error> {
    loader::compile_file(path.as_ref())
}

pub fn compile_with_fusion(source: &str, fuse: bool) -> Result<Program, Error> {
    let tokens = lexer::scan(source)?;
    let statements = parser::parse(tokens)?;
    let resolved = semantic::check(&statements)?;
    compiler::compile(statements, resolved, fuse)
}

pub fn run<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
) -> Result<(), Error> {
    vm::run(program, output, instruction_limit)
}

pub fn run_with_value_slot_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
) -> Result<(), Error> {
    vm::run_with_value_slot_limit(program, output, instruction_limit, value_slot_limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute(source: &str) -> Result<String, Error> {
        let program = compile(source)?;
        let mut output = Vec::new();
        run(&program, &mut output, 100_000)?;
        Ok(String::from_utf8(output).unwrap())
    }

    #[test]
    fn fused_and_unfused_modes_match_and_preserve_budget() {
        let source =
            "var i = 0\nvar sum = 0\nwhile i < 5 {\n sum = sum + i\n i = i + 1\n}\nprint(sum)";
        let program = compile(source).unwrap();
        let mut output = Vec::new();
        run(&program, &mut output, 100).unwrap();
        assert_eq!(output, b"10\n");
        for fuse in [false, true] {
            let program = compile_with_fusion(source, fuse).unwrap();
            let mut output = Vec::new();
            run(&program, &mut output, 100).unwrap();
            assert_eq!(output, b"10\n");
        }
        let unfused = compile_with_fusion("var x = 0\nx = x + 1", false).unwrap();
        let fused = compile_with_fusion("var x = 0\nx = x + 1", true).unwrap();
        let mut output = Vec::new();
        assert_eq!(
            run(&unfused, &mut output, 5).unwrap_err().kind(),
            ErrorKind::Resource
        );
        let mut output = Vec::new();
        run(&fused, &mut output, 4).unwrap();
        let mut output = Vec::new();
        assert_eq!(
            run(&fused, &mut output, 3).unwrap_err().kind(),
            ErrorKind::Resource
        );
    }

    #[test]
    fn fused_overflow_precedes_store_budget_failure() {
        let source = "var n = 9223372036854775807\nn = n + 1";
        for fuse in [false, true] {
            let program = compile_with_fusion(source, fuse).unwrap();
            let error = run(&program, &mut Vec::new(), 5).unwrap_err();
            assert!(error.message.contains("overflow"));
        }
    }

    #[test]
    fn fused_assignments_preserve_source_locals_when_slots_alias() {
        let source = "var x = 7\nx = x + x\nprint(x)";
        for fuse in [false, true] {
            let program = compile_with_fusion(source, fuse).unwrap();
            let mut output = Vec::new();
            run(&program, &mut output, 20).unwrap();
            assert_eq!(output, b"14\n");
        }
    }

    #[test]
    fn fused_and_unfused_assignments_report_overflow() {
        let source = "var n = 9223372036854775807\nn = n + 1";
        for fuse in [false, true] {
            let program = compile_with_fusion(source, fuse).unwrap();
            assert!(
                run(&program, &mut Vec::new(), 100)
                    .unwrap_err()
                    .message
                    .contains("overflow")
            );
        }
    }

    #[test]
    fn if_else_short_circuit_and_break_continue() {
        let source = "var i = 0\nwhile i < 10 {\n i = i + 1\n if i == 2 { continue }\n if i == 5 { break }\n print(i)\n}\nif false { print(99) } else { print(7) }\nprint(false && (1 / 0 == 0))\nprint(true || (1 / 0 == 0))";
        assert_eq!(execute(source).unwrap(), "1\n3\n4\n7\nfalse\ntrue\n");
    }

    #[test]
    fn lets_are_immutable_and_vars_are_mutable() {
        assert!(
            compile("let x = 1\nx = 2")
                .unwrap_err()
                .message
                .contains("immutable")
        );
        assert_eq!(execute("var x = 1\nx = 2\nprint(x)").unwrap(), "2\n");
    }

    #[test]
    fn numeric_separators_and_string_equality() {
        assert_eq!(
            execute("print(1_000_000)\nprint(\"same\" == \"same\")").unwrap(),
            "1000000\ntrue\n"
        );
        assert!(compile("print(1__0)").is_err());
        assert!(
            compile("break")
                .unwrap_err()
                .message
                .contains("outside loop")
        );
    }

    #[test]
    fn arithmetic_precedence_and_output() {
        assert_eq!(execute("let x = 2 + 3 * 4\nprint(x)").unwrap(), "14\n");
    }

    #[test]
    fn loops_and_scopes() {
        let source = "var i = 0\nwhile i < 3 {\n let local = i\n print(local)\n i = i + 1\n}\n";
        assert_eq!(execute(source).unwrap(), "0\n1\n2\n");
    }

    #[test]
    fn strings_and_booleans() {
        assert_eq!(
            execute("let ok = true\nprint(\"runa\")\nprint(ok)").unwrap(),
            "runa\ntrue\n"
        );
    }

    #[test]
    fn minimum_integer_literal_is_supported() {
        assert_eq!(
            execute("print(-9223372036854775808)").unwrap(),
            "-9223372036854775808\n"
        );
        assert!(compile("print(9223372036854775808)").is_err());
    }

    #[test]
    fn detects_overflow_and_division_by_zero() {
        assert!(
            execute("print(9223372036854775807 + 1)")
                .unwrap_err()
                .message
                .contains("overflow")
        );
        assert!(
            execute("print(1 / 0)")
                .unwrap_err()
                .message
                .contains("zero")
        );
    }

    #[test]
    fn instruction_budget_stops_infinite_loop() {
        let program = compile("while true { } ").unwrap();
        let error = run(&program, &mut Vec::new(), 20).unwrap_err();
        assert!(error.message.contains("instruction limit"));
    }

    #[test]
    fn reports_unknown_name_at_source_position() {
        let error = compile("\nprint(missing)").unwrap_err();
        assert_eq!(error.position, Position { line: 2, column: 7 });
    }

    #[test]
    fn compiled_program_can_run_more_than_once() {
        let program = compile("print(42)").unwrap();
        for _ in 0..2 {
            let mut output = Vec::new();
            run(&program, &mut output, 20).unwrap();
            assert_eq!(output, b"42\n");
        }
    }
}
