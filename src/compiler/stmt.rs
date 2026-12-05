use super::{Compiler, LoopContext};
use crate::{Error, Position, parser::Expr, parser::Stmt, semantic::terminates, vm::Instruction};

impl Compiler {
    pub(super) fn statement(
        &mut self,
        s: &Stmt,
        reserved_slot: Option<usize>,
    ) -> Result<(), Error> {
        match s {
            Stmt::Function { .. } | Stmt::TypeDecl(_) => {}
            Stmt::ExportFn { .. } | Stmt::Import { .. } => {}
            Stmt::Mutate {
                root_span,
                path,
                value,
                span,
                node_id,
                ..
            } => {
                let slot = self.resolved_slot(*node_id, root_span.position, true)?;
                let projections = self
                    .resolved
                    .mutation_paths
                    .get(node_id)
                    .cloned()
                    .ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "missing mutation path metadata",
                        )
                    })?;
                let mut steps = Vec::new();
                steps.try_reserve(path.len()).map_err(|e| {
                    Error::at(
                        crate::ErrorKind::Resource,
                        span.position,
                        format!("mutation path allocation failed: {e}"),
                    )
                })?;
                for (segment, projection) in path.iter().zip(&projections) {
                    match (segment, projection) {
                        (
                            crate::parser::MutationSegment::Field { .. },
                            crate::semantic::MutationProjection::Field(index),
                        ) => steps.push(crate::vm::MutationStep::Field(*index)),
                        (
                            crate::parser::MutationSegment::Index { expr, .. },
                            crate::semantic::MutationProjection::Index,
                        ) => {
                            self.expression(expr)?;
                            steps.push(crate::vm::MutationStep::Index);
                        }
                        _ => return self.err(span.position, "mutation path metadata mismatch"),
                    }
                }
                self.expression(value)?;
                let index_count = steps
                    .iter()
                    .filter(|step| matches!(step, crate::vm::MutationStep::Index))
                    .count();
                let needs_extended_path = steps.len() > 15
                    || steps
                        .iter()
                        .any(|step| matches!(step, crate::vm::MutationStep::Field(field) if *field >= 15));
                if needs_extended_path {
                    let mut encoded_path = Vec::new();
                    encoded_path.try_reserve(steps.len()).map_err(|e| {
                        Error::at(
                            crate::ErrorKind::Resource,
                            span.position,
                            format!("mutation path allocation failed: {e}"),
                        )
                    })?;
                    for step in &steps {
                        let encoded = match step {
                            crate::vm::MutationStep::Field(field) => u32::try_from(*field)
                                .map_err(|_| {
                                    Error::at(
                                        crate::ErrorKind::Compile,
                                        span.position,
                                        "mutation field index exceeds format limit",
                                    )
                                })?,
                            crate::vm::MutationStep::Index => u32::MAX,
                        };
                        encoded_path.push(encoded);
                    }
                    let path_id = self.mutation_paths.len();
                    self.mutation_paths.push(encoded_path);
                    self.code.push(Instruction::MutatePath(
                        slot,
                        index_count,
                        path_id,
                        steps.len(),
                        span.position,
                    ));
                } else {
                    let mut field_path = 0u64;
                    for (position, step) in steps.iter().enumerate() {
                        let encoded = match step {
                            crate::vm::MutationStep::Field(field) => *field as u64,
                            crate::vm::MutationStep::Index => 15,
                        };
                        field_path |= encoded << (position * 4);
                    }
                    self.code.push(Instruction::Mutate(
                        slot,
                        index_count,
                        field_path,
                        steps.len(),
                        span.position,
                    ));
                }
            }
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
                let initializer_owned = crate::semantic::expression_node_id(e)
                    .is_some_and(|id| self.resolved.own_exprs.contains(&id));
                if info.own && !initializer_owned {
                    self.code
                        .push(Instruction::OwnNew(info.ty.0 as usize, span.position));
                }
                let slot = if let Some(slot) = reserved_slot {
                    slot
                } else {
                    let slot = self.next_local;
                    if slot == self.local_types.len() {
                        self.local_types.push(info.ty);
                        self.local_owns.push(info.own);
                    } else {
                        self.local_types[slot] = info.ty;
                        self.local_owns[slot] = info.own;
                    }
                    self.next_local += 1;
                    self.max_local = self.max_local.max(self.next_local);
                    slot
                };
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
                self.push_scope(span.position);
                self.statements(then_branch)?;
                self.pop_scope(!terminates(then_branch), span.position);
                if let Some(else_branch) = else_branch {
                    let then_terminates = terminates(then_branch);
                    let end_jump = if then_terminates {
                        None
                    } else {
                        let site = self.code.len();
                        self.code.push(Instruction::Jump(usize::MAX));
                        Some(site)
                    };
                    let else_start = self.code.len();
                    self.code[false_jump] = Instruction::JumpIfFalse(else_start, span.position);
                    self.push_scope(span.position);
                    self.statements(else_branch)?;
                    self.pop_scope(!terminates(else_branch), span.position);
                    if let Some(end_jump) = end_jump {
                        let end = self.code.len();
                        self.code[end_jump] = Instruction::Jump(end);
                    }
                } else {
                    let end = self.code.len();
                    self.code[false_jump] = Instruction::JumpIfFalse(end, span.position);
                }
            }
            Stmt::Match { value, arms, span } => {
                self.expression(value)?;
                let value_node = crate::semantic::expression_node_id(value).ok_or_else(|| {
                    Error::at_span(
                        crate::ErrorKind::Compile,
                        *span,
                        "missing match value identity",
                    )
                })?;
                let value_type = self
                    .resolved
                    .expr_types
                    .get(&value_node)
                    .copied()
                    .ok_or_else(|| {
                        Error::at_span(crate::ErrorKind::Compile, *span, "missing match value type")
                    })?
                    .0 as usize;
                match self.resolved.type_table.get(value_type) {
                    Some(crate::semantic::TypeDesc::Result { .. }) => {
                        let ok_arm = arms
                            .iter()
                            .find(|arm| {
                                matches!(arm.pattern, crate::parser::MatchPattern::Ok { .. })
                            })
                            .ok_or_else(|| {
                                Error::at_span(
                                    crate::ErrorKind::Compile,
                                    *span,
                                    "missing Ok match arm",
                                )
                            })?;
                        let err_arm = arms
                            .iter()
                            .find(|arm| {
                                matches!(arm.pattern, crate::parser::MatchPattern::Err { .. })
                            })
                            .ok_or_else(|| {
                                Error::at_span(
                                    crate::ErrorKind::Compile,
                                    *span,
                                    "missing Err match arm",
                                )
                            })?;
                        self.code.push(Instruction::Dup);
                        self.code.push(Instruction::ResultIsOk(span.position));
                        let err_jump = self.code.len();
                        self.code
                            .push(Instruction::JumpIfFalse(usize::MAX, span.position));
                        self.match_payload_arm(
                            ok_arm,
                            Instruction::ResultPayload(value_type, false, span.position),
                            span.position,
                        )?;
                        let end_jump = if terminates(&ok_arm.body) {
                            None
                        } else {
                            let site = self.code.len();
                            self.code.push(Instruction::Jump(usize::MAX));
                            Some(site)
                        };
                        let err_start = self.code.len();
                        self.code[err_jump] = Instruction::JumpIfFalse(err_start, span.position);
                        self.match_payload_arm(
                            err_arm,
                            Instruction::ResultPayload(value_type, true, span.position),
                            span.position,
                        )?;
                        if let Some(site) = end_jump {
                            let end = self.code.len();
                            self.code[site] = Instruction::Jump(end);
                        }
                    }
                    Some(crate::semantic::TypeDesc::Option(_)) => {
                        let some_arm = arms
                            .iter()
                            .find(|arm| {
                                matches!(arm.pattern, crate::parser::MatchPattern::Some { .. })
                            })
                            .ok_or_else(|| {
                                Error::at_span(
                                    crate::ErrorKind::Compile,
                                    *span,
                                    "missing Some match arm",
                                )
                            })?;
                        let none_arm = arms
                            .iter()
                            .find(|arm| {
                                matches!(arm.pattern, crate::parser::MatchPattern::None { .. })
                            })
                            .ok_or_else(|| {
                                Error::at_span(
                                    crate::ErrorKind::Compile,
                                    *span,
                                    "missing None match arm",
                                )
                            })?;
                        self.code.push(Instruction::Dup);
                        self.code.push(Instruction::OptionIsSome(span.position));
                        let none_jump = self.code.len();
                        self.code
                            .push(Instruction::JumpIfFalse(usize::MAX, span.position));
                        self.match_payload_arm(
                            some_arm,
                            Instruction::OptionPayload(value_type, span.position),
                            span.position,
                        )?;
                        let end_jump = if terminates(&some_arm.body) {
                            None
                        } else {
                            let site = self.code.len();
                            self.code.push(Instruction::Jump(usize::MAX));
                            Some(site)
                        };
                        let none_start = self.code.len();
                        self.code[none_jump] = Instruction::JumpIfFalse(none_start, span.position);
                        self.code.push(Instruction::Pop(span.position));
                        self.push_scope(span.position);
                        self.statements(&none_arm.body)?;
                        self.pop_scope(!terminates(&none_arm.body), span.position);
                        if let Some(site) = end_jump {
                            let end = self.code.len();
                            self.code[site] = Instruction::Jump(end);
                        }
                    }
                    _ => {
                        return Err(Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "match value must be Result or Option",
                        ));
                    }
                }
            }
            Stmt::Break(p) => {
                let Some(scope_depth) = self.loops.last().map(|context| context.scope_depth) else {
                    return Err(Error::at(
                        crate::ErrorKind::Compile,
                        *p,
                        "`break` outside loop",
                    ));
                };
                self.drop_loop_scopes(scope_depth, *p);
                let site = self.code.len();
                self.code.push(Instruction::Jump(usize::MAX));
                self.loops.last_mut().unwrap().breaks.push(site);
            }
            Stmt::Continue(p) => {
                let Some((start, scope_depth)) = self
                    .loops
                    .last()
                    .map(|context| (context.start, context.scope_depth))
                else {
                    return self.err(*p, "`continue` outside loop");
                };
                self.drop_loop_scopes(scope_depth, *p);
                self.code.push(Instruction::Jump(start));
            }
            Stmt::Print(e, span) => {
                self.expression(e)?;
                self.code.push(Instruction::Print(span.position));
            }
            Stmt::Expr(e, span) => {
                self.expression(e)?;
                self.code.push(Instruction::Pop(span.position));
            }
            Stmt::Drop { span, node_id, .. } => {
                let binding_id =
                    self.resolved
                        .references
                        .get(node_id)
                        .copied()
                        .ok_or_else(|| {
                            Error::at_span(
                                crate::ErrorKind::Compile,
                                *span,
                                "semantic invariant failed: unresolved drop binding",
                            )
                        })?;
                let slot = self
                    .binding_slots
                    .get(&binding_id)
                    .copied()
                    .ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: dropped binding has no local slot",
                        )
                    })?;
                self.code.push(Instruction::DropSlot(slot, span.position));
            }
            Stmt::Trait { .. } => {
                // Declarations only: no code is generated, and the semantic
                // layer has already checked every impl against them.
            }
            Stmt::Impl { .. } => {
                // Methods are compiled as ordinary functions by the driver in
                // `compiler::mod`, which owns the code layout.
            }
            Stmt::For {
                binding: _,
                iterable,
                body,
                node_id,
                temp_ids,
                span,
            } => {
                self.for_in(*node_id, iterable, body, temp_ids, span.position)?;
            }
            Stmt::Block(body) => {
                self.push_scope(Position { line: 1, column: 1 });
                self.statements(body)?;
                self.pop_scope(!terminates(body), Position { line: 1, column: 1 });
            }
            Stmt::While(cond, body, span) => {
                let start = self.code.len();
                self.expression(cond)?;
                let exit = self.code.len();
                self.code
                    .push(Instruction::JumpIfFalse(usize::MAX, span.position));
                let scope_depth = self.scope_bindings.len();
                self.loops.push(LoopContext {
                    start,
                    scope_depth,
                    breaks: Vec::new(),
                });
                self.push_scope(span.position);
                self.statements(body)?;
                self.pop_scope(!terminates(body), span.position);
                if !terminates(body) {
                    self.code.push(Instruction::Jump(start));
                }
                let end = self.code.len();
                self.code[exit] = Instruction::JumpIfFalse(end, span.position);
                for site in self.loops.pop().unwrap().breaks {
                    self.code[site] = Instruction::Jump(end);
                }
            }
        }
        Ok(())
    }

    fn match_payload_arm(
        &mut self,
        arm: &crate::parser::MatchArm,
        payload: Instruction,
        position: Position,
    ) -> Result<(), Error> {
        self.code.push(payload);
        let node_id = match arm.pattern {
            crate::parser::MatchPattern::Ok { node_id, .. }
            | crate::parser::MatchPattern::Err { node_id, .. }
            | crate::parser::MatchPattern::Some { node_id, .. } => node_id,
            crate::parser::MatchPattern::None { .. } => {
                return self.err(position, "None match arm has no payload");
            }
        };
        let binding_id = self.binding_id(node_id, position)?;
        let binding = self.resolved.binding(binding_id).ok_or_else(|| {
            Error::at(
                crate::ErrorKind::Compile,
                position,
                "semantic invariant failed: unknown match binding",
            )
        })?;
        let slot = self.next_local;
        if slot == self.local_types.len() {
            self.local_types.push(binding.ty);
            self.local_owns.push(false);
        } else {
            self.local_types[slot] = binding.ty;
            self.local_owns[slot] = false;
        }
        self.next_local += 1;
        self.max_local = self.max_local.max(self.next_local);
        self.push_scope_at(position, slot);
        if self.binding_slots.insert(binding_id, slot).is_some() {
            return self.err(
                position,
                "semantic invariant failed: duplicate match binding",
            );
        }
        self.scope_bindings.last_mut().unwrap().push(binding_id);
        self.code.push(Instruction::Store(slot));
        self.statements(&arm.body)?;
        self.pop_scope(!terminates(&arm.body), position);
        Ok(())
    }

    /// Lowers `for x in <iterable> { ... }`.
    ///
    /// Both legal iterables collapse to one loop shape: a cursor that starts at
    /// the first position, a bound it stops at, and a projection from cursor to
    /// element. For an array the projection is an index into the snapshot, so
    /// `for x in xs` yields `xs[0]`, `xs[1]`, ... For a range the cursor *is*
    /// the element and the bound is the end, so `for i in a..b` yields
    /// `a`, `a + 1`, ... and the loop variable is simply the counter.
    ///
    /// The bound is recomputed each iteration, matching how `while` re-checks
    /// its condition on every back edge: an array's `length` is a cheap native
    /// call, and a range's end is a local load.
    fn for_in(
        &mut self,
        node_id: crate::parser::NodeId,
        iterable: &Expr,
        body: &[Stmt],
        temp_ids: &[crate::parser::NodeId],
        position: Position,
    ) -> Result<(), Error> {
        let (snapshot_slot, cursor_slot) = self.declare_for_temps(temp_ids, position)?;
        let range = match iterable {
            Expr::Range(start, end, span, _) => {
                // end occupies the snapshot slot; the cursor begins one before
                // the first value, because the increment happens first.
                self.expression(end)?;
                self.code.push(Instruction::Store(snapshot_slot));
                self.expression(start)?;
                self.code.push(Instruction::Int(1));
                self.code.push(Instruction::Sub(position));
                self.code.push(Instruction::Store(cursor_slot));
                Some(span.position)
            }
            other => {
                self.expression(other)?;
                self.code.push(Instruction::Store(snapshot_slot));
                // One below the first index; the head advances before reading.
                self.code.push(Instruction::Int(-1));
                self.code.push(Instruction::Store(cursor_slot));
                None
            }
        };
        // Increment-then-test, so a `continue` that jumps back to the head
        // still advances the cursor instead of spinning forever. Both bounds are
        // snapshotted before the loop starts, so the body cannot extend or
        // shrink the iteration range by reassigning a variable the bound
        // mentions.
        let head = self.code.len();
        self.code.push(Instruction::Load(cursor_slot));
        self.code.push(Instruction::Int(1));
        self.code.push(Instruction::Add(position));
        self.code.push(Instruction::Store(cursor_slot));
        // The bound lands on the stack before the cursor — for an array the
        // native call has to consume the snapshot first — and `Gt` treats that
        // order as `bound > cursor`, which is the loop condition. Swapping the
        // pushes to use a more natural `<` is not possible without caching the
        // bound in a third slot.
        match range {
            Some(_) => {
                self.code.push(Instruction::Load(snapshot_slot));
            }
            None => {
                self.code.push(Instruction::Load(snapshot_slot));
                self.code.push(Instruction::NativeCall(
                    crate::vm::native::native_id::LENGTH,
                    1,
                    0,
                    position,
                ));
            }
        }
        self.code.push(Instruction::Load(cursor_slot));
        self.code.push(Instruction::Gt(position));
        let exit = self.code.len();
        self.code
            .push(Instruction::JumpIfFalse(usize::MAX, position));
        // `continue` must land back at the condition, and `break` past the
        // whole loop, so both need the scope state the body's scope produces —
        // which is why the depth is taken before the scope opens.
        let scope_depth = self.scope_bindings.len();
        self.push_scope(position);
        let slot = self.declare_for_binding(node_id, position)?;
        // x = <projection>
        match range {
            Some(_) => self.code.push(Instruction::Load(cursor_slot)),
            None => {
                self.code.push(Instruction::Load(snapshot_slot));
                self.code.push(Instruction::Load(cursor_slot));
                self.code.push(Instruction::ArrayGet(position));
            }
        }
        self.code.push(Instruction::Store(slot));
        self.loops.push(LoopContext {
            start: head,
            scope_depth,
            breaks: Vec::new(),
        });
        self.statements(body)?;
        let breaks = self.loops.pop().unwrap().breaks;
        self.pop_scope(!terminates(body), position);
        self.code.push(Instruction::Jump(head));
        let end = self.code.len();
        self.code[exit] = Instruction::JumpIfFalse(end, position);
        for site in breaks {
            self.code[site] = Instruction::Jump(end);
        }
        Ok(())
    }

    /// Allocates the loop's own two slots from the semantic layer's hidden
    /// declarations. They live outside the body scope so the cursor survives
    /// the iteration that declared it.
    fn declare_for_temps(
        &mut self,
        temp_ids: &[crate::parser::NodeId],
        position: Position,
    ) -> Result<(usize, usize), Error> {
        let mut slots = Vec::new();
        for temp in temp_ids {
            let binding_id = self.binding_id(*temp, position)?;
            let info = self
                .resolved
                .binding(binding_id)
                .ok_or_else(|| self.err(position, "for-in temp is unresolved"))
                .map_err(|err| err.expect("err builds an Error"))?;
            let ty = info.ty;
            let slot = self.next_local;
            if slot == self.local_types.len() {
                self.local_types.push(ty);
                self.local_owns.push(false);
            } else {
                self.local_types[slot] = ty;
                self.local_owns[slot] = false;
            }
            self.next_local += 1;
            self.max_local = self.max_local.max(self.next_local);
            self.scope_bindings.last_mut().unwrap().push(binding_id);
            slots.push((binding_id, slot));
        }
        for (binding_id, slot) in &slots {
            if self.binding_slots.insert(*binding_id, *slot).is_some() {
                return self.err(position, "semantic invariant failed: duplicate for-in temp");
            }
        }
        let mut slots = slots.into_iter().map(|(_, slot)| slot);
        let snapshot = slots.next().unwrap_or(0);
        let cursor = slots.next().unwrap_or(0);
        Ok((snapshot, cursor))
    }

    /// Allocates the loop variable's slot inside the body scope.
    fn declare_for_binding(
        &mut self,
        node_id: crate::parser::NodeId,
        position: Position,
    ) -> Result<usize, Error> {
        let binding_id = self.binding_id(node_id, position)?;
        let info = self
            .resolved
            .binding(binding_id)
            .ok_or_else(|| self.err(position, "for-in binding is unresolved"))
            .map_err(|err| err.expect("err builds an Error"))?;
        let ty = info.ty;
        let slot = self.next_local;
        if slot == self.local_types.len() {
            self.local_types.push(ty);
            self.local_owns.push(false);
        } else {
            self.local_types[slot] = ty;
            self.local_owns[slot] = false;
        }
        self.next_local += 1;
        self.max_local = self.max_local.max(self.next_local);
        if self.binding_slots.insert(binding_id, slot).is_some() {
            return self.err(
                position,
                "semantic invariant failed: duplicate for-in binding",
            );
        }
        self.scope_bindings.last_mut().unwrap().push(binding_id);
        Ok(slot)
    }
}
