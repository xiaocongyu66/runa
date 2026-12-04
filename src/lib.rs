mod arena;
mod budget;
mod bytecode;
mod bytecode_verify;
mod compiler;
pub mod host;
mod lexer;
mod loader;
mod parser;
mod scope;
mod semantic;
mod typed_verify;
mod vm;

use std::fmt;
use std::io::Write;

pub use budget::{
    Budget, BudgetDimension, BudgetExhausted, BudgetPool, BudgetScope, BudgetScopeKind,
    BudgetWarning, RunReport,
};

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
    resource_detail: Option<Box<BudgetExhausted>>,
}

impl Error {
    pub fn new(kind: ErrorKind, span: Span, message: impl Into<String>) -> Self {
        Self {
            position: span.position,
            message: message.into(),
            kind,
            span,
            resource_detail: None,
        }
    }

    pub(crate) fn with_resource_detail(mut self, detail: BudgetExhausted) -> Self {
        self.resource_detail = Some(Box::new(detail));
        self
    }

    pub fn resource_detail(&self) -> Option<&BudgetExhausted> {
        self.resource_detail.as_deref()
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
    version: u16,
    code: Vec<vm::Instruction<()>>,
    positions: Vec<Position>,
    constants: Vec<String>,
    locals: usize,
    functions: Vec<FunctionInfo>,
    types: Vec<semantic::TypeDesc>,
    records: Vec<semantic::RecordLayout>,
    function_types: Vec<FunctionTypeInfo>,
    local_types: Vec<semantic::TypeId>,
    local_owns: Vec<bool>,
    entry_function: Option<usize>,
    mutation_paths: Vec<Vec<u32>>,
    region_budgets: Vec<typed_verify::RegionBudgetSummary>,
}

impl Program {
    pub(crate) fn region_budget_summaries(
        &self,
    ) -> Result<Vec<typed_verify::RegionBudgetSummary>, Error> {
        let root_locals = self
            .region_budgets
            .iter()
            .map(|summary| summary.root_local_slots)
            .collect::<Vec<_>>();
        typed_verify::verify_with_summary(typed_verify::VerifyInput {
            version: self.version,
            ops: &self
                .code
                .iter()
                .map(vm::typed_verify_op)
                .collect::<Vec<_>>(),
            types: &self.types,
            constant_count: self.constants.len(),
            local_count: self.locals,
            root_locals: &root_locals,
            local_types: &self.local_types,
            local_owns: &self.local_owns,
            functions: &self.functions,
            signatures: &self.function_types,
            records: &self.records,
            mutation_paths: &self.mutation_paths,
        })
    }

    #[cfg(test)]
    fn type_table(&self) -> &[semantic::TypeDesc] {
        &self.types
    }

    #[cfg(test)]
    fn record_layouts(&self) -> &[semantic::RecordLayout] {
        &self.records
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        bytecode::encode(self)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        bytecode::decode(bytes)
    }

    fn verify(&self) -> Result<(), Error> {
        if self.positions.len() != self.code.len() {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode position table length mismatch",
            ));
        }
        if self.version != bytecode::V8
            && self.code.iter().any(|instruction| {
                matches!(
                    instruction,
                    vm::Instruction::EnterScope(..)
                        | vm::Instruction::ExitScope(..)
                        | vm::Instruction::UnwindScopes(..)
                )
            })
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain V8 scope operations",
            ));
        }
        if !matches!(self.version, bytecode::V6 | bytecode::V7 | bytecode::V8)
            && self.code.iter().any(|instruction| {
                matches!(
                    instruction,
                    vm::Instruction::OwnNew(..)
                        | vm::Instruction::OwnMove(..)
                        | vm::Instruction::OwnClone(..)
                        | vm::Instruction::OwnIndex(..)
                        | vm::Instruction::OwnField(..)
                )
            })
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain V6 operations",
            ));
        }
        if !matches!(self.version, bytecode::V6 | bytecode::V7 | bytecode::V8)
            && (self.local_owns.iter().any(|own| *own)
                || self.function_types.iter().any(|signature| {
                    signature.result_own
                        || signature.param_owns.iter().any(|own| *own)
                        || signature.local_owns.iter().any(|own| *own)
                }))
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain V6 ownership metadata",
            ));
        }
        if !matches!(self.version, bytecode::V7 | bytecode::V8)
            && (self
                .types
                .iter()
                .any(|ty| matches!(ty, semantic::TypeDesc::Fn { .. }))
                || self.code.iter().any(|instruction| {
                    matches!(
                        instruction,
                        vm::Instruction::FunctionRef(..)
                            | vm::Instruction::MakeClosure(..)
                            | vm::Instruction::CallIndirect(..)
                    )
                })
                || self
                    .function_types
                    .iter()
                    .any(|signature| signature.is_closure || !signature.captures.is_empty()))
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain V7 closure metadata",
            ));
        }
        if matches!(self.version, bytecode::V7 | bytecode::V8)
            && self.function_types.iter().any(|signature| {
                let value_type_is_fn = matches!(
                    self.types.get(signature.value_type.0 as usize),
                    Some(semantic::TypeDesc::Fn { params, result })
                        if params == &signature.params && result == &signature.result
                );
                let allow_plain_placeholder = self.version == bytecode::V8
                    && !signature.is_closure
                    && !matches!(
                        self.types.get(signature.value_type.0 as usize),
                        Some(semantic::TypeDesc::Fn { .. })
                    );
                (!value_type_is_fn && !allow_plain_placeholder)
                    || (signature.is_closure
                        && (signature.result_own || signature.param_owns.iter().any(|own| *own)))
                    || signature
                        .captures
                        .iter()
                        .enumerate()
                        .any(|(index, capture)| {
                            capture.slot != signature.params.len() + index
                                || capture.slot >= signature.locals.len()
                                || signature.local_owns.get(capture.slot) != Some(&capture.own)
                                || self.types.get(capture.ty.0 as usize).is_none()
                        })
            })
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "invalid V7 closure metadata",
            ));
        }
        if !matches!(
            self.version,
            bytecode::V5 | bytecode::V6 | bytecode::V7 | bytecode::V8
        ) && self.code.iter().any(|instruction| {
            matches!(
                instruction,
                vm::Instruction::RefNew(..)
                    | vm::Instruction::RefGet(..)
                    | vm::Instruction::RefSet(..)
                    | vm::Instruction::WeakDowngrade(..)
                    | vm::Instruction::WeakUpgrade(..)
                    | vm::Instruction::OptionIsSome(..)
                    | vm::Instruction::OptionPayload(..)
                    | vm::Instruction::Pop(..)
                    | vm::Instruction::DropSlot(..)
            )
        }) {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain V5 operations",
            ));
        }
        if self.version == bytecode::V1 {
            if self.types
                != [
                    semantic::TypeDesc::Int,
                    semantic::TypeDesc::Bool,
                    semantic::TypeDesc::String,
                ]
                || !self.records.is_empty()
                || self.entry_function.is_some()
                || self.local_types.len() != self.locals
                || self.local_types.iter().any(|ty| ty.0 > 2)
                || self.function_types.len() != self.functions.len()
                || self.function_types.iter().any(|f| {
                    f.params.iter().any(|ty| ty.0 > 2)
                        || f.result.0 > 2
                        || f.locals.iter().any(|ty| ty.0 > 2)
                })
            {
                return Err(Error::at(
                    ErrorKind::Compile,
                    Position { line: 1, column: 1 },
                    "V1 bytecode cannot contain aggregate type metadata",
                ));
            }
            return crate::bytecode_verify::verify(
                &self.code.iter().map(vm::verify_op).collect::<Vec<_>>(),
                self.constants.len(),
                self.locals,
                &self.functions,
            );
        }
        if !matches!(
            self.version,
            bytecode::V2
                | bytecode::V3
                | bytecode::V4
                | bytecode::V5
                | bytecode::V6
                | bytecode::V7
                | bytecode::V8
        ) || self.local_types.len() != self.locals
            || self.local_owns.len() != self.locals
            || self.function_types.len() != self.functions.len()
            || self
                .records
                .len()
                .checked_add(3)
                .is_none_or(|count| count > self.types.len())
            || self
                .function_types
                .iter()
                .zip(&self.functions)
                .any(|(signature, function)| {
                    signature.locals.len() != function.locals
                        || signature.params.len() != function.params
                        || signature.param_owns.len() != function.params
                        || signature.local_owns.len() != function.locals
                        || signature.locals.get(..signature.params.len())
                            != Some(signature.params.as_slice())
                })
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "invalid bytecode type metadata",
            ));
        }
        if self.types.first() != Some(&semantic::TypeDesc::Int)
            || self.types.get(1) != Some(&semantic::TypeDesc::Bool)
            || self.types.get(2) != Some(&semantic::TypeDesc::String)
            || self.types.iter().enumerate().any(|(index, ty)| match ty {
                semantic::TypeDesc::Int => index != 0,
                semantic::TypeDesc::Bool => index != 1,
                semantic::TypeDesc::String => index != 2,
                semantic::TypeDesc::Array(element) => element.0 as usize >= self.types.len(),
                semantic::TypeDesc::Record(record) => record.0 as usize >= self.records.len(),
                semantic::TypeDesc::Result { ok, err } => {
                    ok.0 as usize >= self.types.len() || err.0 as usize >= self.types.len()
                }
                semantic::TypeDesc::Ref(item)
                | semantic::TypeDesc::WeakRef(item)
                | semantic::TypeDesc::Option(item) => item.0 as usize >= self.types.len(),
                semantic::TypeDesc::Fn { params, result } => {
                    params.iter().any(|ty| ty.0 as usize >= self.types.len())
                        || result.0 as usize >= self.types.len()
                }
            })
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "invalid bytecode type table",
            ));
        }
        if self.version == bytecode::V2
            && (self.entry_function.is_some()
                || self
                    .types
                    .iter()
                    .any(|ty| matches!(ty, semantic::TypeDesc::Result { .. })))
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "V2 bytecode cannot contain Result or entry metadata",
            ));
        }
        if matches!(self.version, bytecode::V2 | bytecode::V3 | bytecode::V4)
            && self.types.iter().any(|ty| {
                matches!(
                    ty,
                    semantic::TypeDesc::Ref(_)
                        | semantic::TypeDesc::WeakRef(_)
                        | semantic::TypeDesc::Option(_)
                )
            })
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain V5 type metadata",
            ));
        }
        if !matches!(
            self.version,
            bytecode::V4 | bytecode::V5 | bytecode::V6 | bytecode::V7 | bytecode::V8
        ) && (!self.mutation_paths.is_empty()
            || self
                .code
                .iter()
                .any(|instruction| matches!(instruction, vm::Instruction::MutatePath(..))))
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode version cannot contain extended mutation paths",
            ));
        }
        for instruction in &self.code {
            if let vm::Instruction::MutatePath(_, _, path_id, path_len, _) = *instruction
                && (path_len == 0
                    || self
                        .mutation_paths
                        .get(path_id)
                        .is_none_or(|path| path.len() != path_len || path.is_empty()))
            {
                return Err(Error::at(
                    ErrorKind::Compile,
                    Position { line: 1, column: 1 },
                    "invalid extended mutation path metadata",
                ));
            }
        }
        if let Some(entry) = self.entry_function
            && (!matches!(
                self.version,
                bytecode::V3
                    | bytecode::V4
                    | bytecode::V5
                    | bytecode::V6
                    | bytecode::V7
                    | bytecode::V8
            ) || self
                .functions
                .get(entry)
                .is_none_or(|function| function.id != entry)
                || self.function_types.get(entry).is_none_or(|signature| {
                    !signature.params.is_empty()
                        || signature.result_own
                        || !matches!(
                            self.types.get(signature.result.0 as usize),
                            Some(semantic::TypeDesc::Result { .. })
                        )
                }))
        {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "invalid bytecode entry function",
            ));
        }
        for (index, record) in self.records.iter().enumerate() {
            if self.types.get(3 + index)
                != Some(&semantic::TypeDesc::Record(semantic::RecordId(
                    index as u32,
                )))
            {
                return Err(Error::at(
                    ErrorKind::Compile,
                    Position { line: 1, column: 1 },
                    "invalid record type metadata",
                ));
            }
            for field in &record.fields {
                if self.types.get(field.ty.0 as usize).is_none() {
                    return Err(Error::at(
                        ErrorKind::Compile,
                        Position { line: 1, column: 1 },
                        "invalid record field type metadata",
                    ));
                }
            }
        }
        for ty in self
            .local_types
            .iter()
            .chain(self.function_types.iter().flat_map(|f| {
                f.params
                    .iter()
                    .chain(std::iter::once(&f.result))
                    .chain(f.locals.iter())
            }))
        {
            if self.types.get(ty.0 as usize).is_none() {
                return Err(Error::at(
                    ErrorKind::Compile,
                    Position { line: 1, column: 1 },
                    "invalid function or local type metadata",
                ));
            }
        }
        let root_locals = self
            .region_budgets
            .iter()
            .map(|summary| summary.root_local_slots)
            .collect::<Vec<_>>();
        let region_budgets =
            crate::typed_verify::verify_with_summary(crate::typed_verify::VerifyInput {
                version: self.version,
                ops: &self
                    .code
                    .iter()
                    .map(vm::typed_verify_op)
                    .collect::<Vec<_>>(),
                types: &self.types,
                constant_count: self.constants.len(),
                local_count: self.locals,
                root_locals: &root_locals,
                local_types: &self.local_types,
                local_owns: &self.local_owns,
                functions: &self.functions,
                signatures: &self.function_types,
                records: &self.records,
                mutation_paths: &self.mutation_paths,
            })?;
        if self.version == bytecode::V8 && self.region_budgets != region_budgets {
            return Err(Error::at(
                ErrorKind::Compile,
                Position { line: 1, column: 1 },
                "bytecode region budget summary mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CaptureMetadata {
    pub ty: semantic::TypeId,
    pub own: bool,
    pub slot: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FunctionTypeInfo {
    pub params: Vec<semantic::TypeId>,
    pub result: semantic::TypeId,
    pub locals: Vec<semantic::TypeId>,
    pub param_owns: Vec<bool>,
    pub result_own: bool,
    pub local_owns: Vec<bool>,
    pub value_type: semantic::TypeId,
    pub is_closure: bool,
    pub captures: Vec<CaptureMetadata>,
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

pub fn compile_legacy(source: &str) -> Result<Program, Error> {
    let tokens = lexer::scan(source)?;
    let statements = parser::parse(tokens)?;
    let resolved = semantic::check(&statements)?;
    compiler::compile_legacy(statements, resolved, true)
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

pub fn run_with_budget<W: Write>(
    program: &Program,
    output: &mut W,
    budget: &Budget,
    warning: &mut dyn FnMut(BudgetWarning) -> bool,
) -> Result<RunReport, Error> {
    vm::run_with_budget(program, output, budget, warning)
}

pub fn run_with_value_slot_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
) -> Result<(), Error> {
    vm::run_with_value_slot_limit(program, output, instruction_limit, value_slot_limit)
}

pub fn run_with_limits<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
    arena_byte_limit: u64,
) -> Result<(), Error> {
    vm::run_with_limits(
        program,
        output,
        instruction_limit,
        value_slot_limit,
        arena_byte_limit,
    )
}

pub fn run_with_rc_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
    arena_byte_limit: u64,
    rc_byte_limit: u64,
) -> Result<(), Error> {
    vm::run_with_rc_limit(
        program,
        output,
        instruction_limit,
        value_slot_limit,
        arena_byte_limit,
        rc_byte_limit,
    )
}

pub fn run_with_own_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
    arena_byte_limit: u64,
    rc_byte_limit: u64,
    own_byte_limit: u64,
) -> Result<(), Error> {
    vm::run_with_own_limit(
        program,
        output,
        instruction_limit,
        value_slot_limit,
        arena_byte_limit,
        rc_byte_limit,
        own_byte_limit,
    )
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
    fn compiled_aggregate_program_carries_layout_metadata() {
        let program = compile("type Point = { x: Int, y: Bool }").unwrap();
        assert_eq!(program.type_table().len(), 4);
        assert_eq!(program.record_layouts()[0].name, "Point");
        assert_eq!(program.record_layouts()[0].fields[0].name, "x");
        assert_eq!(program.record_layouts()[0].fields[1].name, "y");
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
