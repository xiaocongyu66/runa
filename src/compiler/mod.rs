use crate::{
    Error, Position,
    parser::{NodeId, Stmt},
    semantic::{BindingId, ClosureInfo, FunctionId, NativeFunction, ResolvedProgram, terminates},
    vm::Instruction,
};
use std::collections::HashMap;

mod expr;
mod stmt;

pub(super) struct LoopContext {
    pub(super) start: usize,
    pub(super) scope_depth: usize,
    pub(super) breaks: Vec<usize>,
}

fn statement_requires_v5(statement: &Stmt) -> bool {
    match statement {
        Stmt::Drop { .. } | Stmt::Expr(_, _) => true,
        Stmt::ExportFn { function, .. } => statement_requires_v5(function),
        Stmt::Function { body, .. } | Stmt::While(_, body, _) | Stmt::Block(body) => {
            body.iter().any(statement_requires_v5)
        }
        Stmt::If(_, then_branch, else_branch, _) => {
            then_branch.iter().any(statement_requires_v5)
                || else_branch.iter().flatten().any(statement_requires_v5)
        }
        Stmt::Match { arms, .. } => arms
            .iter()
            .any(|arm| arm.body.iter().any(statement_requires_v5)),
        _ => false,
    }
}

pub fn compile(
    statements: Vec<Stmt>,
    resolved: ResolvedProgram,
    fuse: bool,
) -> Result<crate::Program, Error> {
    compile_with_mode(statements, resolved, fuse, true)
}

pub fn compile_legacy(
    statements: Vec<Stmt>,
    resolved: ResolvedProgram,
    fuse: bool,
) -> Result<crate::Program, Error> {
    compile_with_mode(statements, resolved, fuse, false)
}

fn compile_with_mode(
    statements: Vec<Stmt>,
    resolved: ResolvedProgram,
    fuse: bool,
    needs_v8: bool,
) -> Result<crate::Program, Error> {
    let needs_v3 = resolved.main_function.is_some()
        || resolved
            .type_table
            .iter()
            .any(|ty| matches!(ty, crate::semantic::TypeDesc::Result { .. }))
        || resolved
            .native_calls
            .values()
            .any(|native| matches!(native, NativeFunction::Ok | NativeFunction::Err));
    let needs_v7 = !resolved.closures.is_empty()
        || !resolved.function_refs.is_empty()
        || resolved
            .type_table
            .iter()
            .any(|ty| matches!(ty, crate::semantic::TypeDesc::Fn { .. }));
    let needs_v6 = resolved.uses_own;
    let needs_v5 = needs_v8
        || needs_v7
        || needs_v6
        || resolved.type_table.iter().any(|ty| {
            matches!(
                ty,
                crate::semantic::TypeDesc::Ref(_)
                    | crate::semantic::TypeDesc::WeakRef(_)
                    | crate::semantic::TypeDesc::Option(_)
            )
        })
        || resolved.native_calls.values().any(|native| {
            matches!(
                native,
                NativeFunction::Ref
                    | NativeFunction::RefGet
                    | NativeFunction::RefSet
                    | NativeFunction::WeakDowngrade
                    | NativeFunction::WeakUpgrade
            )
        })
        || statements.iter().any(statement_requires_v5);
    let needs_v2 = !resolved.record_layouts.is_empty()
        || !resolved.native_calls.is_empty()
        || resolved.type_table.len() > 3
        || resolved
            .function_types
            .iter()
            .any(|(params, result)| params.iter().any(|ty| ty.0 > 2) || result.0 > 2)
        || resolved.bindings.iter().any(|binding| binding.ty.0 > 2);
    let mut c = Compiler {
        code: Vec::new(),
        constants: Vec::new(),
        binding_slots: HashMap::new(),
        scope_bindings: vec![Vec::new()],
        runtime_scopes: Vec::new(),
        next_scope_id: 0,
        region_root_locals: Vec::new(),
        loops: Vec::new(),
        next_local: 0,
        max_local: 0,
        local_types: Vec::new(),
        local_owns: Vec::new(),
        function_types: Vec::new(),
        typed_slots: needs_v2 || needs_v5,
        fuse,
        functions: Vec::new(),
        mutation_paths: Vec::new(),
        needs_v4: false,
        needs_v5,
        needs_v8,
        resolved,
        current_function: None,
    };
    for statement in &statements {
        if !matches!(
            statement,
            Stmt::Function { .. } | Stmt::ExportFn { .. } | Stmt::Import { .. }
        ) {
            c.statement(statement, None)?;
        }
    }
    c.region_root_locals.push(c.scope_bindings[0].len());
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
            let saved_runtime_scopes = std::mem::take(&mut c.runtime_scopes);
            let saved_locals = (c.next_local, c.max_local, c.current_function);
            let saved_local_types = std::mem::take(&mut c.local_types);
            let saved_local_owns = std::mem::take(&mut c.local_owns);
            c.next_local = 0;
            c.max_local = 0;
            c.current_function = Some(id);
            for (slot, (_, _, span, node_id)) in params.iter().enumerate() {
                let binding_id = c.binding_id(*node_id, span.position)?;
                c.binding_slots.insert(binding_id, slot);
                let binding = c.resolved.binding(binding_id).ok_or_else(|| {
                    Error::at(
                        crate::ErrorKind::Compile,
                        span.position,
                        "semantic invariant failed: unknown parameter binding",
                    )
                })?;
                c.local_types.push(binding.ty);
                c.local_owns.push(binding.own);
                c.scope_bindings[0].push(binding_id);
                c.next_local += 1;
                c.max_local = c.max_local.max(c.next_local);
            }
            c.statements(body)?;
            if !c.typed_slots || !matches!(c.code.last(), Some(Instruction::Return)) {
                c.code.push(Instruction::Return);
            }
            c.region_root_locals.push(c.scope_bindings[0].len());
            let end = c.code.len();
            c.functions.push(crate::FunctionInfo {
                id: id.0,
                entry,
                end,
                params: params.len(),
                locals: c.max_local,
            });
            let (param_types, result) = c.resolved.function_types[id.0].clone();
            let compiled_local_types = c.local_types.clone();
            let compiled_local_owns = c.local_owns.clone();
            let param_owns = c.resolved.function_param_owns[id.0].clone();
            let result_own = c.resolved.function_result_owns[id.0];
            c.function_types.push(crate::FunctionTypeInfo {
                params: param_types,
                result,
                locals: compiled_local_types,
                param_owns,
                result_own,
                local_owns: compiled_local_owns,
                value_type: c.resolved.function_value_types[id.0],
                is_closure: false,
                captures: Vec::new(),
            });
            c.binding_slots = saved_bindings;
            c.scope_bindings = saved_scopes;
            c.runtime_scopes = saved_runtime_scopes;
            (c.next_local, c.max_local, c.current_function) = saved_locals;
            c.local_types = saved_local_types;
            c.local_owns = saved_local_owns;
        }
    }
    let mut closures = c.resolved.closures.values().cloned().collect::<Vec<_>>();
    closures.sort_by_key(|closure| closure.template.0);
    for closure in &closures {
        c.compile_closure_template(closure)?;
    }
    let mut code = Vec::with_capacity(c.code.len());
    let mut positions = Vec::with_capacity(c.code.len());
    for instruction in c.code {
        let (bare, position) = crate::vm::split_instruction(instruction);
        code.push(bare);
        positions.push(position);
    }
    let region_budgets = if needs_v8 {
        c.region_root_locals
            .iter()
            .map(|root_locals| crate::typed_verify::RegionBudgetSummary {
                max_stack_slots: 0,
                max_scope_depth: 0,
                root_local_slots: *root_locals,
                max_active_slots: 0,
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut program = crate::Program {
        version: if needs_v8 {
            crate::bytecode::V8
        } else if needs_v7 {
            crate::bytecode::V7
        } else if needs_v6 {
            crate::bytecode::V6
        } else if c.needs_v5 {
            crate::bytecode::V5
        } else if c.needs_v4 {
            crate::bytecode::V4
        } else if needs_v3 {
            crate::bytecode::V3
        } else if c.typed_slots {
            crate::bytecode::V2
        } else {
            crate::bytecode::V1
        },
        code,
        positions,
        constants: c.constants,
        locals: c.max_local,
        functions: c.functions,
        types: c.resolved.type_table,
        records: c.resolved.record_layouts,
        function_types: c.function_types,
        local_types: c.local_types,
        local_owns: c.local_owns,
        entry_function: c.resolved.main_function.map(|function| function.0),
        mutation_paths: c.mutation_paths,
        region_budgets,
    };
    if needs_v8 {
        program.region_budgets = program.region_budget_summaries()?;
    }
    program.verify()?;
    Ok(program)
}

pub(super) struct Compiler {
    code: Vec<Instruction>,
    constants: Vec<String>,
    binding_slots: HashMap<BindingId, usize>,
    scope_bindings: Vec<Vec<BindingId>>,
    runtime_scopes: Vec<(usize, usize, usize)>,
    next_scope_id: usize,
    region_root_locals: Vec<usize>,
    loops: Vec<LoopContext>,
    next_local: usize,
    max_local: usize,
    local_types: Vec<crate::semantic::TypeId>,
    local_owns: Vec<bool>,
    function_types: Vec<crate::FunctionTypeInfo>,
    typed_slots: bool,
    fuse: bool,
    functions: Vec<crate::FunctionInfo>,
    mutation_paths: Vec<Vec<u32>>,
    needs_v4: bool,
    needs_v5: bool,
    needs_v8: bool,
    resolved: ResolvedProgram,
    current_function: Option<FunctionId>,
}

impl Compiler {
    fn compile_closure_template(&mut self, closure: &ClosureInfo) -> Result<(), Error> {
        let id = closure.template;
        let entry = self.code.len();
        let saved_bindings = std::mem::take(&mut self.binding_slots);
        let saved_scopes = std::mem::replace(&mut self.scope_bindings, vec![Vec::new()]);
        let saved_locals = (self.next_local, self.max_local, self.current_function);
        let saved_local_types = std::mem::take(&mut self.local_types);
        let saved_local_owns = std::mem::take(&mut self.local_owns);
        self.next_local = 0;
        self.max_local = 0;
        self.current_function = Some(id);
        for (slot, (_, _, span, node_id)) in closure.params.iter().enumerate() {
            let binding_id = self.binding_id(*node_id, span.position)?;
            let binding = self.resolved.binding(binding_id).ok_or_else(|| {
                Error::at(
                    crate::ErrorKind::Compile,
                    span.position,
                    "semantic invariant failed: unknown closure parameter binding",
                )
            })?;
            self.binding_slots.insert(binding_id, slot);
            self.local_types.push(binding.ty);
            self.local_owns.push(false);
            self.scope_bindings[0].push(binding_id);
            self.next_local += 1;
            self.max_local = self.max_local.max(self.next_local);
        }
        for capture in &closure.captures {
            let slot = closure.params.len() + capture.slot;
            if slot != self.next_local {
                return self.err(
                    closure.span.position,
                    "closure capture slot layout mismatch",
                );
            }
            let binding = self.resolved.binding(capture.binding).ok_or_else(|| {
                Error::at(
                    crate::ErrorKind::Compile,
                    closure.span.position,
                    "semantic invariant failed: unknown closure capture binding",
                )
            })?;
            self.binding_slots.insert(capture.binding, slot);
            self.local_types.push(capture.ty);
            self.local_owns.push(capture.own);
            self.scope_bindings[0].push(capture.binding);
            let _ = binding;
            self.next_local += 1;
            self.max_local = self.max_local.max(self.next_local);
        }
        self.statements(&closure.body)?;
        if !self.typed_slots || !matches!(self.code.last(), Some(Instruction::Return)) {
            self.code.push(Instruction::Return);
        }
        self.region_root_locals.push(self.scope_bindings[0].len());
        let end = self.code.len();
        self.functions.push(crate::FunctionInfo {
            id: id.0,
            entry,
            end,
            params: closure.params.len(),
            locals: self.max_local,
        });
        let (param_types, result) = self.resolved.function_types[id.0].clone();
        let captures = closure
            .captures
            .iter()
            .map(|capture| crate::CaptureMetadata {
                ty: capture.ty,
                own: capture.own,
                slot: closure.params.len() + capture.slot,
            })
            .collect();
        self.function_types.push(crate::FunctionTypeInfo {
            params: param_types,
            result,
            locals: self.local_types.clone(),
            param_owns: vec![false; closure.params.len()],
            result_own: false,
            local_owns: self.local_owns.clone(),
            value_type: closure.value_type,
            is_closure: true,
            captures,
        });
        self.binding_slots = saved_bindings;
        self.scope_bindings = saved_scopes;
        (self.next_local, self.max_local, self.current_function) = saved_locals;
        self.local_types = saved_local_types;
        self.local_owns = saved_local_owns;
        Ok(())
    }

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

    fn binding_slot(&self, binding_id: BindingId, position: Position) -> Result<usize, Error> {
        let info = self.resolved.binding(binding_id).ok_or_else(|| {
            Error::at(
                crate::ErrorKind::Compile,
                position,
                "semantic invariant failed: unknown binding id",
            )
        })?;
        if info.function != self.current_function {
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

    fn push_scope(&mut self, position: Position) {
        self.push_scope_at(position, self.next_local);
    }

    fn push_scope_at(&mut self, position: Position, local_base: usize) {
        if self.needs_v8 {
            let scope_id = self.next_scope_id;
            self.next_scope_id += 1;
            let site = self.code.len();
            self.code
                .push(Instruction::EnterScope(scope_id, local_base, 0, position));
            self.runtime_scopes.push((site, scope_id, local_base));
        }
        self.scope_bindings.push(Vec::new());
    }

    fn pop_scope(&mut self, fallthrough: bool, position: Position) {
        let runtime_scope = self.runtime_scopes.pop();
        if let Some(bindings) = self.scope_bindings.pop() {
            let local_slots = bindings.len();
            if let Some((site, scope_id, local_base)) = runtime_scope {
                self.code[site] =
                    Instruction::EnterScope(scope_id, local_base, local_slots, position);
            }
            for binding in bindings.into_iter().rev() {
                if self.needs_v5
                    && fallthrough
                    && let Some(slot) = self.binding_slots.remove(&binding)
                {
                    self.code.push(Instruction::DropSlot(slot, position));
                }
                self.binding_slots.remove(&binding);
                if !self.typed_slots {
                    self.next_local -= 1;
                }
            }
        }
        if fallthrough && let Some((_, scope_id, _)) = runtime_scope {
            self.code.push(Instruction::ExitScope(scope_id, position));
        }
    }

    fn drop_loop_scopes(&mut self, scope_depth: usize, position: Position) {
        if !self.needs_v5 {
            return;
        }
        let mut bindings = Vec::new();
        for scope in self.scope_bindings.iter().skip(scope_depth).rev() {
            bindings.extend(scope.iter().rev().copied());
        }
        for binding in bindings {
            if let Some(slot) = self.binding_slots.get(&binding) {
                self.code.push(Instruction::DropSlot(*slot, position));
            }
        }
        if self.needs_v8 {
            self.code.push(Instruction::UnwindScopes(
                scope_depth.saturating_sub(1),
                position,
            ));
        }
    }

    fn statements(&mut self, ss: &[Stmt]) -> Result<(), Error> {
        let mut reserved = self.next_local..self.next_local;
        if self.needs_v8 && self.typed_slots && !self.runtime_scopes.is_empty() {
            // EnterScope encodes one contiguous range, including declarations after a child block.
            for s in ss {
                if let Stmt::Let(_, _, span, _, _, node) = s {
                    let id = self.binding_id(*node, span.position)?;
                    let binding = self.resolved.binding(id).ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "unknown declaration binding",
                        )
                    })?;
                    self.local_types.push(binding.ty);
                    self.local_owns.push(binding.own);
                    self.next_local += 1;
                }
                if terminates(std::slice::from_ref(s)) {
                    break;
                }
            }
            reserved.end = self.next_local;
            self.max_local = self.max_local.max(self.next_local);
        }
        for s in ss {
            let slot = if matches!(s, Stmt::Let(..)) {
                reserved.next()
            } else {
                None
            };
            self.statement(s, slot)?;
            if terminates(std::slice::from_ref(s)) {
                break;
            }
        }
        Ok(())
    }
}
