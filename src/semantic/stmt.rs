use super::control::terminates;
use super::expr::{OwnExpectation, expression, expression_with_ownership, resolve_binding, span};
use super::types::{
    Binding, BindingId, BindingInfo, FunctionId, MutationProjection, ResolvedProgram, ReturnInfo,
    Signature, TypeDesc, TypeId, error, mark_dropped_in_closure, resolve_type,
};
use crate::parser::{Expr, MutationSegment, Stmt};
use crate::{Error, ErrorKind, Position, Span};
use std::collections::HashMap;

pub(super) fn stmt_span(statement: &Stmt) -> Span {
    match statement {
        Stmt::Import { span, .. }
        | Stmt::ExportFn { span, .. }
        | Stmt::Let(_, _, span, _, _, _)
        | Stmt::Assign(_, _, span, _)
        | Stmt::Mutate { span, .. }
        | Stmt::Print(_, span)
        | Stmt::Expr(_, span)
        | Stmt::Drop { span, .. }
        | Stmt::While(_, _, span)
        | Stmt::If(_, _, _, span)
        | Stmt::Match { span, .. }
        | Stmt::Function { span, .. }
        | Stmt::Return(_, span) => *span,
        Stmt::For { span, .. } | Stmt::Trait { span, .. } | Stmt::Impl { span, .. } => *span,
        Stmt::Block(_) | Stmt::TypeDecl(_) => Span {
            start: 0,
            end: 0,
            position: Position { line: 1, column: 1 },
        },
        Stmt::Break(position) | Stmt::Continue(position) => Span {
            start: 0,
            end: 0,
            position: *position,
        },
    }
}

pub(super) fn statements(
    body: &[Stmt],
    r: &mut ResolvedProgram,
    sc: &mut Vec<HashMap<String, Binding>>,
    fs: &HashMap<String, Signature>,
    ret: Option<ReturnInfo>,
    loops: usize,
    fnid: Option<FunctionId>,
) -> Result<(), Error> {
    let mut terminated = false;
    for s in body {
        if terminated {
            return Err(error(ErrorKind::Compile, stmt_span(s), "unreachable code"));
        }
        match s {
            Stmt::TypeDecl(decl) if fnid.is_some() || sc.len() > 1 => {
                return Err(error(
                    ErrorKind::Compile,
                    decl.span,
                    "type declarations must be top-level",
                ));
            }
            Stmt::Function { name_span, .. }
            | Stmt::ExportFn {
                span: name_span, ..
            } => {
                return Err(error(
                    ErrorKind::Compile,
                    *name_span,
                    "nested function declarations are not supported",
                ));
            }
            Stmt::TypeDecl(_) => {}
            Stmt::Import { span, .. } => {
                return Err(error(
                    ErrorKind::Compile,
                    *span,
                    "`import` requires file-based compilation",
                ));
            }
            Stmt::Let(binding_name, v, sp, m, ann, node) => {
                let annotated = if let Some(a) = ann {
                    Some(
                        resolve_type(a, r)
                            .ok_or_else(|| error(ErrorKind::Syntax, *sp, "unknown type"))?,
                    )
                } else {
                    None
                };
                let own = binding_name.own.is_some();
                let expectation = if own {
                    OwnExpectation::Any
                } else {
                    OwnExpectation::Value
                };
                let n = &binding_name.name;
                let (got, _) =
                    match expression_with_ownership(v, r, sc, fs, annotated, ret, expectation) {
                        Ok(got) => got,
                        Err(err)
                            if matches!(v, Expr::Closure { .. })
                                && err.kind() == ErrorKind::Name
                                && (err.message == format!("unknown variable `{n}`")
                                    || err.message == format!("unknown function `{n}`")) =>
                        {
                            return Err(error(
                                ErrorKind::Type,
                                *sp,
                                "recursive closures are not supported",
                            ));
                        }
                        Err(err) => return Err(err),
                    };
                let t = annotated.unwrap_or(got);
                if got != t {
                    return Err(error(ErrorKind::Type, *sp, "initializer type mismatch"));
                }
                if sc.last().unwrap().contains_key(n) {
                    return Err(error(
                        ErrorKind::Name,
                        *sp,
                        format!("`{n}` is already defined in this scope"),
                    ));
                }
                r.uses_own |= own;
                let bid = BindingId(r.bindings.len());
                r.bindings.push(BindingInfo {
                    mutable: *m,
                    function: fnid,
                    ty: t,
                    own,
                });
                r.declarations.insert(*node, bid);
                sc.last_mut().unwrap().insert(
                    n.clone(),
                    Binding {
                        id: bid,
                        ty: t,
                        mutable: *m,
                        dropped: false,
                        own,
                        moved: false,
                    },
                );
            }
            Stmt::Assign(n, v, sp, node) => {
                let b = resolve_binding(n, *sp, Some(*node), false, r, sc)?;
                if !b.mutable {
                    return Err(error(
                        ErrorKind::Type,
                        *sp,
                        format!("cannot assign to immutable variable `{n}`"),
                    ));
                }
                r.references.insert(*node, b.id);
                if expression(v, r, sc, fs, Some(b.ty), ret)? != b.ty {
                    return Err(error(ErrorKind::Type, *sp, "assignment type mismatch"));
                }
            }
            Stmt::Mutate {
                root,
                root_span,
                path,
                value,
                span: sp,
                node_id,
            } => {
                let b = resolve_binding(root, *root_span, Some(*node_id), false, r, sc)?;
                if !b.mutable {
                    return Err(error(
                        ErrorKind::Type,
                        *root_span,
                        "mutation root must be var",
                    ));
                }
                r.references.insert(*node_id, b.id);
                let mut t = b.ty;
                let mut projections = Vec::with_capacity(path.len());
                for p in path {
                    match p {
                        MutationSegment::Field { name, span } => {
                            let ri = match r.type_table[t.0 as usize] {
                                TypeDesc::Record(x) => x.0 as usize,
                                _ => {
                                    return Err(error(
                                        ErrorKind::Type,
                                        *span,
                                        "field projection on non-record",
                                    ));
                                }
                            };
                            let field_index = r.record_layouts[ri]
                                .fields
                                .iter()
                                .position(|field| field.name == *name)
                                .ok_or_else(|| error(ErrorKind::Name, *span, "unknown field"))?;
                            t = r.record_layouts[ri].fields[field_index].ty;
                            projections.push(MutationProjection::Field(field_index));
                        }
                        MutationSegment::Index { expr: i, span: isp } => {
                            if expression(i, r, sc, fs, Some(TypeId(0)), ret)? != TypeId(0) {
                                return Err(error(ErrorKind::Type, *isp, "index must be Int"));
                            }
                            t = match r.type_table[t.0 as usize] {
                                TypeDesc::Array(x) => x,
                                _ => {
                                    return Err(error(
                                        ErrorKind::Type,
                                        *isp,
                                        "index projection on non-array",
                                    ));
                                }
                            };
                            projections.push(MutationProjection::Index);
                        }
                    }
                }
                if expression(value, r, sc, fs, Some(t), ret)? != t {
                    return Err(error(ErrorKind::Type, *sp, "mutation value type mismatch"));
                }
                r.mutation_paths.insert(*node_id, projections);
            }
            Stmt::Print(e, _) | Stmt::Expr(e, _) => {
                expression(e, r, sc, fs, None, ret)?;
            }
            Stmt::Drop {
                name,
                span: drop_span,
                node_id,
            } => {
                if !is_simple_local_name(name) {
                    return Err(error(
                        ErrorKind::Syntax,
                        *drop_span,
                        "drop expects a simple local name",
                    ));
                }
                let binding = resolve_binding(name, *drop_span, Some(*node_id), false, r, sc)?;
                mark_dropped_in_closure(r.active_closures.as_mut_slice(), sc, name, binding.id);
            }
            Stmt::Return(e, s) => {
                let expected =
                    ret.ok_or_else(|| error(ErrorKind::Compile, *s, "`return` outside function"))?;
                let expectation = if expected.own {
                    OwnExpectation::Owned
                } else {
                    OwnExpectation::Value
                };
                let (actual, _) =
                    expression_with_ownership(e, r, sc, fs, Some(expected.ty), ret, expectation)?;
                if actual != expected.ty {
                    return Err(error(ErrorKind::Type, *s, "return value type mismatch"));
                }
            }
            Stmt::Trait { .. } => {
                // Handled before statements run, in `check`: a trait only
                // constrains what impls must provide, so it generates no code
                // and introduces no binding.
            }
            Stmt::Impl { .. } => {
                // Also handled in `check`, which compiles each method as its own
                // function and registers it in the impl table.
            }
            Stmt::For {
                binding,
                iterable,
                body,
                node_id,
                temp_ids,
                span: for_span,
                ..
            } => {
                // Two shapes are legal iterables for now: an array iterates its
                // elements, and a range literal counts from its start. A user
                // type implementing the iteration protocol comes later.
                // One shape check decides everything: an array iterates its
                // elements, a range counts its own numbers. A user type
                // implementing an iteration protocol comes later.
                let (element, iterable_type) =
                    if let Expr::Range(start, end, range_span, _) = iterable {
                        for bound in [start, end] {
                            if expression(bound, r, sc, fs, Some(TypeId(0)), ret)? != TypeId(0) {
                                return Err(error(
                                    ErrorKind::Type,
                                    *range_span,
                                    "range bounds must be Int",
                                ));
                            }
                        }
                        // The iterable itself is not a value, so its slot holds
                        // the end bound directly and the cursor starts at the
                        // range's start.
                        (TypeId(0), TypeId(0))
                    } else {
                        let iterable_type = expression(iterable, r, sc, fs, None, ret)?;
                        match r.type_table.get(iterable_type.0 as usize) {
                            Some(TypeDesc::Array(element)) => (*element, iterable_type),
                            Some(desc) => {
                                return Err(error(
                                    ErrorKind::Type,
                                    *for_span,
                                    format!("for-in requires an array or range, not {desc:?}"),
                                ));
                            }
                            None => {
                                return Err(error(
                                    ErrorKind::Type,
                                    *for_span,
                                    "for-in requires an array or range",
                                ));
                            }
                        }
                    };
                // The iterable snapshot and the cursor. Declaring both as hidden
                // bindings is what lets the compiler's scope teardown count and
                // release them alongside the loop variable.
                let temp_types = [iterable_type, TypeId(0)];
                for temp in temp_ids.iter().zip(temp_types) {
                    let (temp, ty) = temp;
                    let bid = BindingId(r.bindings.len());
                    r.bindings.push(BindingInfo {
                        mutable: true,
                        function: fnid,
                        ty,
                        own: false,
                    });
                    r.declarations.insert(*temp, bid);
                }
                let name = binding.name.clone();
                if sc.last().unwrap().contains_key(&name) {
                    return Err(error(
                        ErrorKind::Name,
                        *for_span,
                        format!("`{name}` is already defined in this scope"),
                    ));
                }
                let bid = BindingId(r.bindings.len());
                r.bindings.push(BindingInfo {
                    mutable: false,
                    function: fnid,
                    ty: element,
                    own: false,
                });
                r.declarations.insert(*node_id, bid);
                let before = sc.clone();
                let mut body_state = before.clone();
                body_state.push(HashMap::new());
                body_state.last_mut().unwrap().insert(
                    name,
                    Binding {
                        id: bid,
                        ty: element,
                        mutable: false,
                        moved: false,
                        dropped: false,
                        own: false,
                    },
                );
                statements(body, r, &mut body_state, fs, ret, loops + 1, fnid)?;
                body_state.pop();
                merge_states(sc, &[before, body_state]);
            }
            Stmt::While(e, b, _) => {
                if expression(e, r, sc, fs, Some(TypeId(1)), ret)? != TypeId(1) {
                    return Err(error(
                        ErrorKind::Type,
                        span(e),
                        "while condition must be Bool",
                    ));
                }
                let before = sc.clone();
                let mut body_state = before.clone();
                body_state.push(HashMap::new());
                statements(b, r, &mut body_state, fs, ret, loops + 1, fnid)?;
                body_state.pop();
                merge_states(sc, &[before, body_state]);
                // The condition is evaluated again on every back edge. Recheck it
                // against the merged state so a move in the condition cannot be
                // repeated on a later iteration.
                if expression(e, r, sc, fs, Some(TypeId(1)), ret)? != TypeId(1) {
                    return Err(error(
                        ErrorKind::Type,
                        span(e),
                        "while condition must be Bool",
                    ));
                }
            }
            Stmt::If(e, a, b, _) => {
                if expression(e, r, sc, fs, Some(TypeId(1)), ret)? != TypeId(1) {
                    return Err(error(ErrorKind::Type, span(e), "if condition must be Bool"));
                }
                let before = sc.clone();
                let mut states = Vec::with_capacity(2);
                states.push(branch_state(a, &before, r, fs, ret, loops, fnid)?);
                if let Some(else_branch) = b {
                    states.push(branch_state(else_branch, &before, r, fs, ret, loops, fnid)?);
                } else {
                    states.push(before.clone());
                }
                merge_states(sc, &states);
            }
            Stmt::Block(b) => {
                sc.push(HashMap::new());
                let z = statements(b, r, sc, fs, ret, loops, fnid);
                sc.pop();
                z?
            }
            Stmt::Match {
                value,
                arms,
                span: match_span,
            } => {
                let value_type = expression(value, r, sc, fs, None, ret)?;
                let (ok_type, err_type, option_payload, kind) = match r
                    .type_table
                    .get(value_type.0 as usize)
                {
                    Some(TypeDesc::Result { ok, err }) => (Some(*ok), Some(*err), None, "Result"),
                    Some(TypeDesc::Option(item)) => (None, None, Some(*item), "Option"),
                    _ => {
                        return Err(error(
                            ErrorKind::Type,
                            *match_span,
                            "match value must be Result or Option",
                        ));
                    }
                };
                if arms.len() != 2 {
                    let message = if kind == "Option" {
                        "Option match requires exactly one Some and one None arm"
                    } else {
                        "Result match requires exactly one Ok and one Err arm"
                    };
                    return Err(error(ErrorKind::Type, *match_span, message));
                }
                let before = sc.clone();
                let mut states = Vec::with_capacity(arms.len());
                let mut seen = [false, false];
                for arm in arms {
                    if let crate::parser::MatchPattern::None { span } = &arm.pattern {
                        if option_payload.is_none() {
                            return Err(error(
                                ErrorKind::Type,
                                *span,
                                "None pattern requires an Option value",
                            ));
                        }
                        if seen[1] {
                            return Err(error(
                                ErrorKind::Type,
                                *span,
                                "duplicate Option match arm",
                            ));
                        }
                        seen[1] = true;
                        let mut state = before.clone();
                        state.push(HashMap::new());
                        statements(&arm.body, r, &mut state, fs, ret, loops, fnid)?;
                        state.pop();
                        states.push(state);
                        continue;
                    }
                    let (name, name_span, node_id, payload_type, index) = match &arm.pattern {
                        crate::parser::MatchPattern::Ok {
                            name,
                            span,
                            node_id,
                        } => (name, *span, *node_id, ok_type, 0),
                        crate::parser::MatchPattern::Err {
                            name,
                            span,
                            node_id,
                        } => (name, *span, *node_id, err_type, 1),
                        crate::parser::MatchPattern::Some {
                            name,
                            span,
                            node_id,
                        } => (name, *span, *node_id, option_payload, 0),
                        crate::parser::MatchPattern::None { .. } => unreachable!(),
                    };
                    let payload_type = payload_type.ok_or_else(|| {
                        error(
                            ErrorKind::Type,
                            name_span,
                            format!("{kind} match pattern does not match value type"),
                        )
                    })?;
                    if seen[index] {
                        return Err(error(
                            ErrorKind::Type,
                            name_span,
                            format!("duplicate {kind} match arm"),
                        ));
                    }
                    seen[index] = true;
                    let mut state = before.clone();
                    state.push(HashMap::new());
                    let binding = BindingId(r.bindings.len());
                    r.bindings.push(BindingInfo {
                        mutable: false,
                        function: fnid,
                        ty: payload_type,
                        own: false,
                    });
                    r.declarations.insert(node_id, binding);
                    state.last_mut().unwrap().insert(
                        name.clone(),
                        Binding {
                            id: binding,
                            ty: payload_type,
                            mutable: false,
                            dropped: false,
                            own: false,
                            moved: false,
                        },
                    );
                    statements(&arm.body, r, &mut state, fs, ret, loops, fnid)?;
                    state.pop();
                    states.push(state);
                }
                merge_states(sc, &states);
                if !seen[0] || !seen[1] {
                    let message = if kind == "Option" {
                        "Option match requires both Some and None arms"
                    } else {
                        "Result match requires both Ok and Err arms"
                    };
                    return Err(error(ErrorKind::Type, *match_span, message));
                }
            }
            Stmt::Break(p) | Stmt::Continue(p) if loops == 0 => {
                return Err(crate::Error::at(
                    ErrorKind::Compile,
                    *p,
                    "loop control outside loop",
                ));
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
        terminated = terminates(std::slice::from_ref(s));
    }
    Ok(())
}

fn branch_state(
    body: &[Stmt],
    before: &[HashMap<String, Binding>],
    r: &mut ResolvedProgram,
    fs: &HashMap<String, Signature>,
    ret: Option<ReturnInfo>,
    loops: usize,
    fnid: Option<FunctionId>,
) -> Result<Vec<HashMap<String, Binding>>, Error> {
    let mut state = before.to_vec();
    state.push(HashMap::new());
    statements(body, r, &mut state, fs, ret, loops, fnid)?;
    state.pop();
    Ok(state)
}

fn merge_states(target: &mut [HashMap<String, Binding>], states: &[Vec<HashMap<String, Binding>>]) {
    if states.is_empty() {
        return;
    }
    for (scope_index, target_scope) in target.iter_mut().enumerate() {
        for (name, binding) in target_scope.iter_mut() {
            for state in states {
                if let Some(other) = state[scope_index].get(name)
                    && other.id == binding.id
                {
                    binding.moved |= other.moved;
                    binding.dropped |= other.dropped;
                }
            }
        }
    }
}

fn is_simple_local_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(ch) if ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}
