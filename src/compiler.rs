use crate::{
    Error, Position,
    parser::{Expr, NodeId, Op, Stmt},
    semantic::{BindingId, FunctionId, ResolvedProgram},
    vm::Instruction,
};
use std::collections::HashMap;

struct LoopContext {
    start: usize,
    breaks: Vec<usize>,
}

pub fn compile(
    statements: Vec<Stmt>,
    resolved: ResolvedProgram,
    fuse: bool,
) -> Result<crate::Program, Error> {
    let mut c = Compiler {
        code: Vec::new(),
        constants: Vec::new(),
        binding_slots: HashMap::new(),
        scope_bindings: vec![Vec::new()],
        loops: Vec::new(),
        next_local: 0,
        max_local: 0,
        fuse,
        functions: Vec::new(),
        resolved,
        current_function: None,
    };
    for statement in &statements {
        if !matches!(
            statement,
            Stmt::Function { .. } | Stmt::ExportFn { .. } | Stmt::Import { .. }
        ) {
            c.statement(statement)?;
        }
    }
    c.code.push(Instruction::Halt);
    for stmt in statements.iter() {
        let function_stmt = match stmt {
            Stmt::ExportFn { function, .. } => function.as_ref(),
            other => other,
        };
        if let Stmt::Function {
            function_id,
            params,
            body,
            ..
        } = function_stmt
        {
            let entry = c.code.len();
            let id = c.resolved.function_id(*function_id).ok_or_else(|| {
                Error::at(
                    crate::ErrorKind::Compile,
                    Position { line: 1, column: 1 },
                    "semantic invariant failed: missing function identity",
                )
            })?;
            let saved_bindings = std::mem::take(&mut c.binding_slots);
            let saved_scopes = std::mem::replace(&mut c.scope_bindings, vec![Vec::new()]);
            let saved_locals = (c.next_local, c.max_local, c.current_function);
            c.next_local = 0;
            c.max_local = 0;
            c.current_function = Some(id);
            for (slot, (_, _, span, node_id)) in params.iter().enumerate() {
                let binding_id = c.binding_id(*node_id, span.position)?;
                c.binding_slots.insert(binding_id, slot);
                c.scope_bindings[0].push(binding_id);
                c.next_local += 1;
                c.max_local = c.max_local.max(c.next_local);
            }
            c.statements(body)?;
            c.code.push(Instruction::Return);
            let end = c.code.len();
            c.functions.push(crate::FunctionInfo {
                id: id.0,
                entry,
                end,
                params: params.len(),
                locals: c.max_local,
            });
            c.binding_slots = saved_bindings;
            c.scope_bindings = saved_scopes;
            (c.next_local, c.max_local, c.current_function) = saved_locals;
        }
    }
    let program = crate::Program {
        code: c.code,
        constants: c.constants,
        locals: c.max_local,
        functions: c.functions,
    };
    program.verify()?;
    Ok(program)
}
struct Compiler {
    code: Vec<Instruction>,
    constants: Vec<String>,
    binding_slots: HashMap<BindingId, usize>,
    scope_bindings: Vec<Vec<BindingId>>,
    loops: Vec<LoopContext>,
    next_local: usize,
    max_local: usize,
    fuse: bool,
    functions: Vec<crate::FunctionInfo>,
    resolved: ResolvedProgram,
    current_function: Option<FunctionId>,
}
impl Compiler {
    fn err<T>(&self, p: Position, m: &str) -> Result<T, Error> {
        Err(Error::at(crate::ErrorKind::Compile, p, m))
    }
    fn binding_id(&self, node_id: NodeId, position: Position) -> Result<BindingId, Error> {
        self.resolved
            .declarations
            .get(&node_id)
            .copied()
            .ok_or_else(|| {
                Error::at(
                    crate::ErrorKind::Compile,
                    position,
                    "semantic invariant failed: missing declaration resolution",
                )
            })
    }

    fn resolved_slot(
        &self,
        node_id: NodeId,
        position: Position,
        require_mutable: bool,
    ) -> Result<usize, Error> {
        let binding_id = self
            .resolved
            .references
            .get(&node_id)
            .copied()
            .ok_or_else(|| {
                Error::at(
                    crate::ErrorKind::Compile,
                    position,
                    "semantic invariant failed: missing reference resolution",
                )
            })?;
        let info = self.resolved.binding(binding_id).ok_or_else(|| {
            Error::at(
                crate::ErrorKind::Compile,
                position,
                "semantic invariant failed: unknown binding id",
            )
        })?;
        if info.function != self.current_function || (require_mutable && !info.mutable) {
            return self.err(
                position,
                "semantic invariant failed: invalid binding context",
            );
        }
        self.binding_slots.get(&binding_id).copied().ok_or_else(|| {
            Error::at(
                crate::ErrorKind::Compile,
                position,
                "semantic invariant failed: binding has no local slot",
            )
        })
    }

    fn push_scope(&mut self) {
        self.scope_bindings.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        if let Some(bindings) = self.scope_bindings.pop() {
            for binding in bindings.into_iter().rev() {
                self.binding_slots.remove(&binding);
                self.next_local -= 1;
            }
        }
    }
    fn statements(&mut self, ss: &[Stmt]) -> Result<(), Error> {
        for s in ss {
            self.statement(s)?;
        }
        Ok(())
    }
    fn statement(&mut self, s: &Stmt) -> Result<(), Error> {
        match s {
            Stmt::Function { .. } => {}
            Stmt::ExportFn { .. } | Stmt::Import { .. } => {}
            Stmt::Return(value, _) => {
                self.expression(value)?;
                self.code.push(Instruction::Return);
            }
            Stmt::Let(_, e, span, _, _, node_id) => {
                self.expression(e)?;
                let binding_id = self.binding_id(*node_id, span.position)?;
                let info = self.resolved.binding(binding_id).ok_or_else(|| {
                    Error::at(
                        crate::ErrorKind::Compile,
                        span.position,
                        "semantic invariant failed: unknown declaration binding",
                    )
                })?;
                if info.function != self.current_function {
                    return self.err(
                        span.position,
                        "semantic invariant failed: declaration context mismatch",
                    );
                }
                let slot = self.next_local;
                self.next_local += 1;
                self.max_local = self.max_local.max(self.next_local);
                if self.binding_slots.insert(binding_id, slot).is_some() {
                    return self.err(
                        span.position,
                        "semantic invariant failed: duplicate binding id",
                    );
                }
                self.scope_bindings.last_mut().unwrap().push(binding_id);
                self.code.push(Instruction::Store(slot));
            }
            Stmt::Assign(_, e, span, node_id) => {
                let slot = self.resolved_slot(*node_id, span.position, true)?;
                let start = self.code.len();
                self.expression(e)?;
                let fused = if self.fuse {
                    match self.code[start..] {
                        [
                            Instruction::Load(a),
                            Instruction::Load(b),
                            Instruction::Add(p),
                        ] => Some(Instruction::AddLocalsTo(slot, a, b, p)),
                        [
                            Instruction::Load(a),
                            Instruction::Int(b),
                            Instruction::Add(p),
                        ] => Some(Instruction::AddLocalImmediateTo(slot, a, b, p)),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(instruction) = fused {
                    self.code.truncate(start);
                    self.code.push(instruction);
                } else {
                    self.code.push(Instruction::Store(slot));
                }
            }
            Stmt::If(condition, then_branch, else_branch, span) => {
                self.expression(condition)?;
                let false_jump = self.code.len();
                self.code
                    .push(Instruction::JumpIfFalse(usize::MAX, span.position));
                self.push_scope();
                self.statements(then_branch)?;
                self.pop_scope();
                if let Some(else_branch) = else_branch {
                    let end_jump = self.code.len();
                    self.code.push(Instruction::Jump(usize::MAX));
                    let else_start = self.code.len();
                    self.code[false_jump] = Instruction::JumpIfFalse(else_start, span.position);
                    self.push_scope();
                    self.statements(else_branch)?;
                    self.pop_scope();
                    let end = self.code.len();
                    self.code[end_jump] = Instruction::Jump(end);
                } else {
                    let end = self.code.len();
                    self.code[false_jump] = Instruction::JumpIfFalse(end, span.position);
                }
            }
            Stmt::Break(p) => {
                let Some(context) = self.loops.last_mut() else {
                    return Err(Error::at(
                        crate::ErrorKind::Compile,
                        *p,
                        "`break` outside loop",
                    ));
                };
                let site = self.code.len();
                self.code.push(Instruction::Jump(usize::MAX));
                context.breaks.push(site);
            }
            Stmt::Continue(p) => {
                let Some(context) = self.loops.last() else {
                    return self.err(*p, "`continue` outside loop");
                };
                self.code.push(Instruction::Jump(context.start));
            }
            Stmt::Print(e, span) => {
                self.expression(e)?;
                self.code.push(Instruction::Print(span.position));
            }
            Stmt::Block(body) => {
                self.push_scope();
                self.statements(body)?;
                self.pop_scope();
            }
            Stmt::While(cond, body, span) => {
                let start = self.code.len();
                self.expression(cond)?;
                let exit = self.code.len();
                self.code
                    .push(Instruction::JumpIfFalse(usize::MAX, span.position));
                self.loops.push(LoopContext {
                    start,
                    breaks: Vec::new(),
                });
                self.push_scope();
                self.statements(body)?;
                self.pop_scope();
                self.code.push(Instruction::Jump(start));
                let end = self.code.len();
                self.code[exit] = Instruction::JumpIfFalse(end, span.position);
                for site in self.loops.pop().unwrap().breaks {
                    self.code[site] = Instruction::Jump(end);
                }
            }
        }
        Ok(())
    }
    fn expression(&mut self, e: &Expr) -> Result<(), Error> {
        match e {
            Expr::Call(_, args, span, node_id) => {
                for arg in args {
                    self.expression(arg)?;
                }
                let function = self.resolved.calls.get(node_id).copied().ok_or_else(|| {
                    Error::at_span(
                        crate::ErrorKind::Compile,
                        *span,
                        "semantic invariant failed: unresolved function call",
                    )
                })?;
                self.code
                    .push(Instruction::Call(function.0, args.len(), span.position));
            }
            Expr::Int(n, span) => {
                let value = i64::try_from(*n).map_err(|_| {
                    Error::at_span(
                        crate::ErrorKind::Compile,
                        *span,
                        "integer literal out of range",
                    )
                })?;
                self.code.push(Instruction::Int(value));
            }
            Expr::Bool(b, _) => self.code.push(Instruction::Bool(*b)),
            Expr::Str(s, _) => {
                let id = self.constants.len();
                self.constants.push(s.clone());
                self.code.push(Instruction::Str(id));
            }
            Expr::Var(_, span, node_id) => {
                self.code.push(Instruction::Load(self.resolved_slot(
                    *node_id,
                    span.position,
                    false,
                )?));
            }
            Expr::UnaryMinus(inner, span) => {
                self.expression(inner)?;
                self.code.push(Instruction::Neg(span.position));
            }
            Expr::UnaryNot(inner, span) => {
                self.expression(inner)?;
                self.code.push(Instruction::Not(span.position));
            }
            Expr::Binary(a, op, b, span) => {
                self.expression(a)?;
                if matches!(op, Op::And | Op::Or) {
                    self.code.push(Instruction::AssertBool(span.position));
                    let jump = self.code.len();
                    self.code.push(if matches!(op, Op::And) {
                        Instruction::JumpIfFalseKeep(usize::MAX, span.position)
                    } else {
                        Instruction::JumpIfTrueKeep(usize::MAX, span.position)
                    });
                    self.expression(b)?;
                    self.code.push(Instruction::AssertBool(span.position));
                    let end = self.code.len();
                    self.code[jump] = if matches!(op, Op::And) {
                        Instruction::JumpIfFalseKeep(end, span.position)
                    } else {
                        Instruction::JumpIfTrueKeep(end, span.position)
                    };
                    return Ok(());
                }
                self.expression(b)?;
                self.code.push(match op {
                    Op::Add => Instruction::Add(span.position),
                    Op::Sub => Instruction::Sub(span.position),
                    Op::Mul => Instruction::Mul(span.position),
                    Op::Div => Instruction::Div(span.position),
                    Op::Mod => Instruction::Mod(span.position),
                    Op::Eq => Instruction::Eq(span.position),
                    Op::Ne => Instruction::Ne(span.position),
                    Op::Lt => Instruction::Lt(span.position),
                    Op::Le => Instruction::Le(span.position),
                    Op::Gt => Instruction::Gt(span.position),
                    Op::Ge => Instruction::Ge(span.position),
                    Op::And | Op::Or => unreachable!(),
                });
            }
        }
        Ok(())
    }
}
