use super::Compiler;
use crate::{
    Error,
    parser::{Expr, Op},
    semantic::NativeFunction,
    vm::Instruction,
};

impl Compiler {
    pub(super) fn expression(&mut self, e: &Expr) -> Result<(), Error> {
        match e {
            Expr::Call(_, args, span, node_id) => {
                if let Some(indirect) = self.resolved.indirect_calls.get(node_id).copied() {
                    let binding_id = indirect.callee.ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: named indirect call has no callee binding",
                        )
                    })?;
                    let slot = self.binding_slot(binding_id, span.position)?;
                    let owned = self
                        .resolved
                        .binding(binding_id)
                        .is_some_and(|binding| binding.own);
                    self.code.push(if owned {
                        Instruction::OwnMove(slot, span.position)
                    } else {
                        Instruction::Load(slot)
                    });
                    for arg in args {
                        self.expression(arg)?;
                    }
                    self.code.push(Instruction::CallIndirect(
                        indirect.ty.0 as usize,
                        args.len(),
                        span.position,
                    ));
                    return Ok(());
                }
                for arg in args {
                    self.expression(arg)?;
                }
                if let Some(native) = self.resolved.native_calls.get(node_id).copied() {
                    if let Some(id) = native.native_id() {
                        // `type_id` is the result type of this specific call,
                        // needed by natives whose result depends on the operand.
                        let type_id = self
                            .resolved
                            .expr_types
                            .get(node_id)
                            .copied()
                            .unwrap_or(crate::semantic::TypeId(2));
                        self.code.push(Instruction::NativeCall(
                            id,
                            args.len(),
                            type_id.0 as usize,
                            span.position,
                        ));
                        return Ok(());
                    }
                    let instruction = match native {
                        // Everything with a native id already emitted above.
                        NativeFunction::Ok | NativeFunction::Err => {
                            let type_id =
                                self.resolved.expr_types.get(node_id).copied().ok_or_else(
                                    || {
                                        Error::at_span(
                                            crate::ErrorKind::Compile,
                                            *span,
                                            "missing Result constructor type",
                                        )
                                    },
                                )?;
                            Instruction::ResultNew(
                                type_id.0 as usize,
                                matches!(native, NativeFunction::Err),
                                span.position,
                            )
                        }
                        NativeFunction::Ref
                        | NativeFunction::RefGet
                        | NativeFunction::RefSet
                        | NativeFunction::WeakDowngrade
                        | NativeFunction::WeakUpgrade => {
                            let type_id =
                                self.resolved.expr_types.get(node_id).copied().ok_or_else(
                                    || {
                                        Error::at_span(
                                            crate::ErrorKind::Compile,
                                            *span,
                                            "missing reference operation result type",
                                        )
                                    },
                                )?;
                            match native {
                                NativeFunction::Ref => {
                                    Instruction::RefNew(type_id.0 as usize, span.position)
                                }
                                NativeFunction::RefGet => {
                                    Instruction::RefGet(type_id.0 as usize, span.position)
                                }
                                NativeFunction::RefSet => {
                                    Instruction::RefSet(type_id.0 as usize, span.position)
                                }
                                NativeFunction::WeakDowngrade => {
                                    Instruction::WeakDowngrade(type_id.0 as usize, span.position)
                                }
                                NativeFunction::WeakUpgrade => {
                                    Instruction::WeakUpgrade(type_id.0 as usize, span.position)
                                }
                                _ => unreachable!(),
                            }
                        }
                        // These keep their own dedicated opcode; the ones above
                        // this match already went out as NativeCall.
                        NativeFunction::Length
                        | NativeFunction::Slice
                        | NativeFunction::Join
                        | NativeFunction::Split
                        | NativeFunction::Concat
                        | NativeFunction::ToStr => unreachable!("emitted as NativeCall above"),
                    };
                    self.code.push(instruction);
                } else {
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
            }
            Expr::Invoke(callee, args, span, node_id) => {
                self.expression(callee)?;
                for arg in args {
                    self.expression(arg)?;
                }
                let indirect = self
                    .resolved
                    .indirect_calls
                    .get(node_id)
                    .copied()
                    .ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: unresolved indirect call",
                        )
                    })?;
                self.code.push(Instruction::CallIndirect(
                    indirect.ty.0 as usize,
                    args.len(),
                    span.position,
                ));
            }
            Expr::Closure { node_id, .. } => {
                let closure = self
                    .resolved
                    .closures
                    .get(node_id)
                    .cloned()
                    .ok_or_else(|| {
                        Error::at(
                            crate::ErrorKind::Compile,
                            crate::Position { line: 1, column: 1 },
                            "semantic invariant failed: unresolved closure template",
                        )
                    })?;
                for capture in &closure.captures {
                    let slot = self.binding_slot(capture.source, closure.span.position)?;
                    self.code.push(if capture.own {
                        Instruction::OwnMove(slot, closure.span.position)
                    } else {
                        Instruction::Load(slot)
                    });
                }
                self.code.push(Instruction::MakeClosure(
                    closure.template.0,
                    closure.captures.len(),
                    closure.captures.iter().any(|capture| capture.own),
                    closure.span.position,
                ));
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
                node_id,
            } => {
                if self.resolved.own_exprs.contains(node_id) {
                    if method != "clone" || !args.is_empty() {
                        return Err(Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: invalid owned method call",
                        ));
                    }
                    let Expr::Var(_, receiver_span, receiver_id) = receiver.as_ref() else {
                        return Err(Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: owned clone receiver is not local",
                        ));
                    };
                    let slot = self.resolved_slot(*receiver_id, receiver_span.position, false)?;
                    self.code.push(Instruction::OwnClone(slot, span.position));
                    return Ok(());
                }
                self.expression(receiver)?;
                for arg in args {
                    self.expression(arg)?;
                }
                let native = self
                    .resolved
                    .native_calls
                    .get(node_id)
                    .copied()
                    .ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: unresolved method call",
                        )
                    })?;
                let type_id = self
                    .resolved
                    .expr_types
                    .get(node_id)
                    .copied()
                    .ok_or_else(|| {
                        Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "missing method call result type",
                        )
                    })?;
                let instruction = match (native, method.as_str()) {
                    (NativeFunction::RefGet, "get") => {
                        Instruction::RefGet(type_id.0 as usize, span.position)
                    }
                    (NativeFunction::RefSet, "set") => {
                        Instruction::RefSet(type_id.0 as usize, span.position)
                    }
                    (NativeFunction::WeakDowngrade, "downgrade") => {
                        Instruction::WeakDowngrade(type_id.0 as usize, span.position)
                    }
                    (NativeFunction::WeakUpgrade, "upgrade") => {
                        Instruction::WeakUpgrade(type_id.0 as usize, span.position)
                    }
                    _ => {
                        return Err(Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: invalid method call",
                        ));
                    }
                };
                self.code.push(instruction);
            }
            Expr::Array(items, span, node_id) => {
                for item in items {
                    self.expression(item)?;
                }
                let type_id = self.resolved.expr_types.get(node_id).ok_or_else(|| {
                    Error::at_span(crate::ErrorKind::Compile, *span, "missing array type")
                })?;
                self.code.push(Instruction::ArrayNew(
                    type_id.0 as usize,
                    items.len(),
                    span.position,
                ));
            }
            Expr::Record {
                fields,
                span,
                node_id,
                ..
            } => {
                let type_id = self.resolved.expr_types.get(node_id).ok_or_else(|| {
                    Error::at_span(crate::ErrorKind::Compile, *span, "missing record type")
                })?;
                let record_id = type_id.0.checked_sub(3).ok_or_else(|| {
                    Error::at_span(crate::ErrorKind::Compile, *span, "invalid record type")
                })? as usize;
                let field_names = self.resolved.record_layouts[record_id]
                    .fields
                    .iter()
                    .map(|field| field.name.clone())
                    .collect::<Vec<_>>();
                for field_name in field_names {
                    let (_, _, value) = fields
                        .iter()
                        .find(|(name, _, _)| *name == field_name)
                        .ok_or_else(|| {
                            Error::at_span(
                                crate::ErrorKind::Compile,
                                *span,
                                "missing record field value",
                            )
                        })?;
                    self.expression(value)?;
                }
                self.code.push(Instruction::RecordNew(
                    record_id,
                    fields.len(),
                    span.position,
                ));
            }
            Expr::Field(base, name, span, _) => {
                let base_id = crate::semantic::expression_node_id(base).ok_or_else(|| {
                    Error::at_span(
                        crate::ErrorKind::Compile,
                        *span,
                        "missing field base identity",
                    )
                })?;
                let owned_base = self.resolved.own_exprs.contains(&base_id);
                let owned_slot = if owned_base {
                    let Expr::Var(_, base_span, base_node) = base.as_ref() else {
                        return Err(Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: owned field receiver is not local",
                        ));
                    };
                    Some(self.resolved_slot(*base_node, base_span.position, false)?)
                } else {
                    self.expression(base)?;
                    None
                };
                let type_id = self
                    .resolved
                    .expr_types
                    .get(&base_id)
                    .map(|ty| ty.0 as usize)
                    .ok_or_else(|| {
                        Error::at_span(crate::ErrorKind::Compile, *span, "missing field base type")
                    })?;
                let record_id = type_id.checked_sub(3).ok_or_else(|| {
                    Error::at_span(crate::ErrorKind::Compile, *span, "invalid record type")
                })?;
                let field = self.resolved.record_layouts[record_id]
                    .fields
                    .iter()
                    .position(|f| f.name == *name)
                    .ok_or_else(|| {
                        Error::at_span(crate::ErrorKind::Compile, *span, "unknown record field")
                    })?;
                if let Some(slot) = owned_slot {
                    self.code
                        .push(Instruction::OwnField(slot, field, span.position));
                } else {
                    self.code
                        .push(Instruction::RecordGet(record_id, field, span.position));
                }
            }
            Expr::Range(_, _, span, _) => {
                return Err(Error::at_span(
                    crate::ErrorKind::Compile,
                    *span,
                    "semantic invariant failed: a range is only valid as a for-in iterable",
                ));
            }
            Expr::Index(base, index, span, _) => {
                let base_id = crate::semantic::expression_node_id(base);
                let owned_base = base_id.is_some_and(|id| self.resolved.own_exprs.contains(&id));
                if owned_base {
                    let Expr::Var(_, base_span, base_node) = base.as_ref() else {
                        return Err(Error::at_span(
                            crate::ErrorKind::Compile,
                            *span,
                            "semantic invariant failed: owned index receiver is not local",
                        ));
                    };
                    let slot = self.resolved_slot(*base_node, base_span.position, false)?;
                    self.expression(index)?;
                    self.code.push(Instruction::OwnIndex(slot, span.position));
                } else {
                    self.expression(base)?;
                    self.expression(index)?;
                    self.code.push(Instruction::ArrayGet(span.position));
                }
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
                if let Some(function) = self.resolved.function_refs.get(node_id).copied() {
                    self.code
                        .push(Instruction::FunctionRef(function.0, span.position));
                    return Ok(());
                }
                let slot = self.resolved_slot(*node_id, span.position, false)?;
                let instruction = if self.resolved.own_exprs.contains(node_id) {
                    Instruction::OwnMove(slot, span.position)
                } else {
                    Instruction::Load(slot)
                };
                self.code.push(instruction);
            }
            Expr::Try(inner, span, _) => {
                self.expression(inner)?;
                let inner_node = crate::semantic::expression_node_id(inner).ok_or_else(|| {
                    Error::at_span(
                        crate::ErrorKind::Compile,
                        *span,
                        "missing `?` operand identity",
                    )
                })?;
                let operand_type = self
                    .resolved
                    .expr_types
                    .get(&inner_node)
                    .copied()
                    .ok_or_else(|| {
                        Error::at_span(crate::ErrorKind::Compile, *span, "missing `?` operand type")
                    })?
                    .0 as usize;
                let function = self.current_function.ok_or_else(|| {
                    Error::at_span(crate::ErrorKind::Compile, *span, "`?` outside function")
                })?;
                let function_result = self.resolved.function_types[function.0].1.0 as usize;
                self.code.push(Instruction::Dup);
                self.code.push(Instruction::ResultIsOk(span.position));
                let err_jump = self.code.len();
                self.code
                    .push(Instruction::JumpIfFalse(usize::MAX, span.position));
                self.code.push(Instruction::ResultPayload(
                    operand_type,
                    false,
                    span.position,
                ));
                let end_jump = self.code.len();
                self.code.push(Instruction::Jump(usize::MAX));
                let err_start = self.code.len();
                self.code[err_jump] = Instruction::JumpIfFalse(err_start, span.position);
                self.code.push(Instruction::ResultPayload(
                    operand_type,
                    true,
                    span.position,
                ));
                self.code
                    .push(Instruction::ResultNew(function_result, true, span.position));
                if self.resolved.function_result_owns[function.0] {
                    self.code
                        .push(Instruction::OwnNew(function_result, span.position));
                }
                self.code.push(Instruction::Return);
                let end = self.code.len();
                self.code[end_jump] = Instruction::Jump(end);
                return Ok(());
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
