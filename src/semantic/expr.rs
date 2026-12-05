pub(super) use super::closure::resolve_binding;
use super::closure::{closure_span, deep_eq_contains_fn, function_value_type};
use super::types::{
    Binding, IndirectCallInfo, NativeFunction, ResolvedProgram, ReturnInfo, Signature, TypeDesc,
    TypeId, array_type, error, lookup_binding_in_closure, option_type, ref_type, result_type,
    weak_ref_type,
};
use crate::parser::{Expr, NodeId, Op};
use crate::{Error, ErrorKind, Span};
use std::collections::HashMap;

pub(super) fn span(e: &Expr) -> Span {
    match e {
        Expr::Int(_, s)
        | Expr::Bool(_, s)
        | Expr::Str(_, s)
        | Expr::Var(_, s, _)
        | Expr::Call(_, _, s, _)
        | Expr::Invoke(_, _, s, _)
        | Expr::UnaryMinus(_, s)
        | Expr::UnaryNot(_, s)
        | Expr::Binary(_, _, _, s)
        | Expr::Array(_, s, _)
        | Expr::Record { span: s, .. }
        | Expr::Field(_, _, s, _)
        | Expr::Index(_, _, s, _)
        | Expr::Range(_, _, s, _)
        | Expr::MethodCall { span: s, .. }
        | Expr::Try(_, s, _) => *s,
        Expr::Closure { params, body, .. } => closure_span(params, body),
    }
}

pub(crate) fn expression_node_id(e: &Expr) -> Option<NodeId> {
    id(e)
}
fn id(e: &Expr) -> Option<NodeId> {
    match e {
        Expr::Var(_, _, i)
        | Expr::Call(_, _, _, i)
        | Expr::Invoke(_, _, _, i)
        | Expr::Closure { node_id: i, .. }
        | Expr::Array(_, _, i)
        | Expr::Record { node_id: i, .. }
        | Expr::Field(_, _, _, i)
        | Expr::Index(_, _, _, i)
        | Expr::MethodCall { node_id: i, .. }
        | Expr::Try(_, _, i) => Some(*i),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OwnExpectation {
    Any,
    Value,
    Owned,
}

pub(super) fn expression(
    e: &Expr,
    r: &mut ResolvedProgram,
    sc: &mut Vec<HashMap<String, Binding>>,
    fs: &HashMap<String, Signature>,
    expected: Option<TypeId>,
    ret: Option<ReturnInfo>,
) -> Result<TypeId, Error> {
    let (t, _) = expression_with_ownership(e, r, sc, fs, expected, ret, OwnExpectation::Value)?;
    Ok(t)
}

pub(super) fn expression_with_ownership(
    e: &Expr,
    r: &mut ResolvedProgram,
    sc: &mut Vec<HashMap<String, Binding>>,
    fs: &HashMap<String, Signature>,
    expected: Option<TypeId>,
    ret: Option<ReturnInfo>,
    own_expectation: OwnExpectation,
) -> Result<(TypeId, bool), Error> {
    let mut owned = false;
    let t = match e {
        Expr::Int(..) => TypeId(0),
        Expr::Bool(..) => TypeId(1),
        Expr::Str(..) => TypeId(2),
        Expr::Var(n, s, i) => match lookup_binding_in_closure(&r.active_closures, sc, n, *s) {
            Ok(_) => {
                let binding = resolve_binding(n, *s, Some(*i), true, r, sc)?;
                owned = binding.own;
                binding.ty
            }
            Err(err) if err.kind() == ErrorKind::Name => {
                if fs.contains_key(n) {
                    function_value_type(n, *s, *i, r, fs)?
                } else {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        },
        Expr::Array(xs, array_span, node_id) => {
            let mut elem = match expected {
                Some(expected) => match r.type_table.get(expected.0 as usize) {
                    Some(TypeDesc::Array(element)) => Some(*element),
                    _ => None,
                },
                None => None,
            };
            for x in xs {
                let tx = expression(x, r, sc, fs, elem, ret)?;
                if elem.is_some_and(|old| old != tx) {
                    return Err(error(
                        ErrorKind::Type,
                        span(x),
                        "array element types differ",
                    ));
                }
                elem = Some(tx);
            }
            let element_type = elem.ok_or_else(|| {
                error(
                    ErrorKind::Type,
                    *array_span,
                    "empty array requires an explicit element type",
                )
            })?;
            let array_type = array_type(r, element_type);
            r.expr_types.insert(*node_id, array_type);
            array_type
        }
        Expr::Record {
            name,
            fields,
            span: s,
            node_id,
        } => {
            let ri = r
                .record_layouts
                .iter()
                .position(|x| x.name == *name)
                .ok_or_else(|| error(ErrorKind::Name, *s, "unknown record type"))?;
            let layout = r.record_layouts[ri].fields.clone();
            if fields.len() != layout.len() {
                return Err(error(
                    ErrorKind::Type,
                    *s,
                    "record fields missing or duplicated",
                ));
            }
            let mut ordered = vec![None; layout.len()];
            for (source_index, (n, _, v)) in fields.iter().enumerate() {
                let ix = layout
                    .iter()
                    .position(|f| f.name == *n)
                    .ok_or_else(|| error(ErrorKind::Name, span(v), "unknown record field"))?;
                if ordered[ix].is_some() {
                    return Err(error(ErrorKind::Name, span(v), "duplicate record field"));
                }
                if expression(v, r, sc, fs, Some(layout[ix].ty), ret)? != layout[ix].ty {
                    return Err(error(
                        ErrorKind::Type,
                        span(v),
                        "record field type mismatch",
                    ));
                }
                ordered[ix] = Some(source_index);
            }
            r.record_literal_fields.insert(
                *node_id,
                ordered
                    .into_iter()
                    .map(|index| index.expect("validated record field"))
                    .collect(),
            );
            TypeId(3 + ri as u32)
        }
        Expr::Field(base, n, s, _) => {
            let (b, _) = projection_base(base, r, sc, fs, ret)?;
            let ri = match r.type_table[b.0 as usize] {
                TypeDesc::Record(x) => x.0 as usize,
                _ => return Err(error(ErrorKind::Type, *s, "field base is not record")),
            };
            r.record_layouts[ri]
                .fields
                .iter()
                .find(|f| f.name == *n)
                .ok_or_else(|| error(ErrorKind::Name, *s, "unknown field"))?
                .ty
        }
        Expr::Index(base, index, s, _) => {
            let (b, _) = projection_base(base, r, sc, fs, ret)?;
            if expression(index, r, sc, fs, Some(TypeId(0)), ret)? != TypeId(0) {
                return Err(error(ErrorKind::Type, span(index), "index must be Int"));
            }
            match r.type_table[b.0 as usize] {
                TypeDesc::Array(t) => t,
                _ => return Err(error(ErrorKind::Type, *s, "index base is not array")),
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            span: s,
            node_id,
        } => {
            if method == "clone" {
                if !args.is_empty() {
                    return Err(method_arity_error(*s, method, 0, args.len()));
                }
                let Expr::Var(name, receiver_span, receiver_id) = receiver.as_ref() else {
                    return Err(error(
                        ErrorKind::Type,
                        *s,
                        "clone requires an owned local receiver",
                    ));
                };
                let binding =
                    resolve_binding(name, *receiver_span, Some(*receiver_id), false, r, sc)?;
                if !binding.own {
                    return Err(error(
                        ErrorKind::Type,
                        *s,
                        "clone requires an owned receiver",
                    ));
                }
                r.references.insert(*receiver_id, binding.id);
                r.own_exprs.insert(*receiver_id);
                r.own_exprs.insert(*node_id);
                r.uses_own = true;
                owned = true;
                binding.ty
            } else {
                let receiver_type = expression(receiver, r, sc, fs, None, ret)?;
                let receiver_desc = r.type_table.get(receiver_type.0 as usize).cloned();
                let (native, result, argument_type) = match receiver_desc {
                    Some(TypeDesc::Ref(item)) => match method.as_str() {
                        "get" => {
                            if !args.is_empty() {
                                return Err(method_arity_error(*s, method, 0, args.len()));
                            }
                            (
                                NativeFunction::RefGet,
                                result_type(r, item, TypeId(2)),
                                None,
                            )
                        }
                        "set" => {
                            if args.len() != 1 {
                                return Err(method_arity_error(*s, method, 1, args.len()));
                            }
                            (
                                NativeFunction::RefSet,
                                result_type(r, item, TypeId(2)),
                                Some(item),
                            )
                        }
                        "downgrade" => {
                            if !args.is_empty() {
                                return Err(method_arity_error(*s, method, 0, args.len()));
                            }
                            (NativeFunction::WeakDowngrade, weak_ref_type(r, item), None)
                        }
                        _ => {
                            return Err(error(
                                ErrorKind::Type,
                                *s,
                                format!("method `{method}` is not supported on Ref<T>"),
                            ));
                        }
                    },
                    Some(TypeDesc::WeakRef(item)) => match method.as_str() {
                        "upgrade" => {
                            if !args.is_empty() {
                                return Err(method_arity_error(*s, method, 0, args.len()));
                            }
                            let strong = ref_type(r, item);
                            (NativeFunction::WeakUpgrade, option_type(r, strong), None)
                        }
                        _ => {
                            return Err(error(
                                ErrorKind::Type,
                                *s,
                                format!("method `{method}` is not supported on WeakRef<T>"),
                            ));
                        }
                    },
                    _ => {
                        return Err(error(
                            ErrorKind::Type,
                            *s,
                            format!("method `{method}` requires a Ref or WeakRef receiver"),
                        ));
                    }
                };
                if let Some(expected) = argument_type {
                    let expectation = if matches!(native, NativeFunction::RefSet) {
                        OwnExpectation::Any
                    } else {
                        OwnExpectation::Value
                    };
                    let (actual, argument_owned) = expression_with_ownership(
                        &args[0],
                        r,
                        sc,
                        fs,
                        Some(expected),
                        ret,
                        expectation,
                    )?;
                    if argument_owned && super::closure::deep_eq_contains_fn(r, actual) {
                        return Err(error(
                            ErrorKind::Type,
                            span(&args[0]),
                            "an owned closure environment cannot be moved into a Ref",
                        ));
                    }
                    if actual != expected {
                        return Err(error(
                            ErrorKind::Type,
                            span(&args[0]),
                            "method argument type mismatch",
                        ));
                    }
                }
                r.native_calls.insert(*node_id, native);
                result
            }
        }
        Expr::Call(n, args, s, node) => {
            if n == "Some" || n == "None" {
                return Err(error(
                    ErrorKind::Type,
                    *s,
                    "Some and None are match patterns, not expression constructors",
                ));
            }
            if n == "Ok" || n == "Err" {
                if args.len() != 1 {
                    return Err(error(
                        ErrorKind::Type,
                        *s,
                        format!("Result constructor `{n}` expects one argument"),
                    ));
                }
                let result_type = expected.ok_or_else(|| {
                    error(
                        ErrorKind::Type,
                        *s,
                        "Result constructor requires an expected Result type",
                    )
                })?;
                let (ok, err) = match r.type_table.get(result_type.0 as usize) {
                    Some(TypeDesc::Result { ok, err }) => (*ok, *err),
                    _ => {
                        return Err(error(
                            ErrorKind::Type,
                            *s,
                            "Result constructor expected a Result type",
                        ));
                    }
                };
                let payload_type = if n == "Ok" { ok } else { err };
                if expression(&args[0], r, sc, fs, Some(payload_type), ret)? != payload_type {
                    return Err(error(
                        ErrorKind::Type,
                        span(&args[0]),
                        "Result payload type mismatch",
                    ));
                }
                r.native_calls.insert(
                    *node,
                    if n == "Ok" {
                        NativeFunction::Ok
                    } else {
                        NativeFunction::Err
                    },
                );
                result_type
            } else {
                let native = if fs.contains_key(n) {
                    None
                } else {
                    NativeFunction::from_name(n)
                };
                if let Some(native) = native {
                    let arity = match native {
                        NativeFunction::Length | NativeFunction::Ref | NativeFunction::ToStr => 1,
                        NativeFunction::Slice => 3,
                        NativeFunction::Join | NativeFunction::Split | NativeFunction::Concat => 2,
                        _ => unreachable!(),
                    };
                    if args.len() != arity {
                        return Err(error(
                            ErrorKind::Type,
                            *s,
                            format!(
                                "native function `{n}` expects {arity} arguments, got {}",
                                args.len()
                            ),
                        ));
                    }
                    let mut result = match native {
                        NativeFunction::Length => TypeId(0),
                        NativeFunction::Slice => TypeId(0),
                        NativeFunction::Join => TypeId(2),
                        NativeFunction::Split => TypeId(0),
                        NativeFunction::Concat => TypeId(2),
                        NativeFunction::ToStr => TypeId(2),
                        NativeFunction::Ref => TypeId(0),
                        _ => unreachable!(),
                    };
                    for (index, arg) in args.iter().enumerate() {
                        let arg_expected = match (native, index) {
                            (NativeFunction::Length, _) => None,
                            (NativeFunction::Slice, 0) => None,
                            (NativeFunction::Slice, _) => Some(TypeId(0)),
                            (NativeFunction::Join, 0) => None,
                            (NativeFunction::Join, _) => Some(TypeId(2)),
                            (NativeFunction::Split, _) => Some(TypeId(2)),
                            (NativeFunction::Concat, _) => Some(TypeId(2)),
                            (NativeFunction::ToStr, _) => None,
                            (NativeFunction::Ref, _) => {
                                expected.and_then(|ty| match r.type_table.get(ty.0 as usize) {
                                    Some(TypeDesc::Ref(item)) => Some(*item),
                                    _ => None,
                                })
                            }
                            _ => None,
                        };
                        let expectation = if matches!(native, NativeFunction::Ref) {
                            OwnExpectation::Any
                        } else {
                            OwnExpectation::Value
                        };
                        let (actual, argument_owned) = expression_with_ownership(
                            arg,
                            r,
                            sc,
                            fs,
                            arg_expected,
                            ret,
                            expectation,
                        )?;
                        if argument_owned && super::closure::deep_eq_contains_fn(r, actual) {
                            return Err(error(
                                ErrorKind::Type,
                                span(arg),
                                "an owned closure environment cannot be moved into a Ref",
                            ));
                        }
                        let valid = match native {
                            NativeFunction::Length => {
                                actual == TypeId(2)
                                    || matches!(
                                        r.type_table.get(actual.0 as usize),
                                        Some(TypeDesc::Array(_))
                                    )
                            }
                            NativeFunction::Slice => {
                                if index == 0 {
                                    result = actual;
                                    actual == TypeId(2)
                                        || matches!(
                                            r.type_table.get(actual.0 as usize),
                                            Some(TypeDesc::Array(_))
                                        )
                                } else {
                                    actual == TypeId(0)
                                }
                            }
                            NativeFunction::Join => {
                                if index == 0 {
                                    matches!(
                                        r.type_table.get(actual.0 as usize),
                                        Some(TypeDesc::Array(element)) if *element == TypeId(2)
                                    )
                                } else {
                                    actual == TypeId(2)
                                }
                            }
                            NativeFunction::Concat => actual == TypeId(2),
                            NativeFunction::ToStr => actual == TypeId(0) || actual == TypeId(1),
                            NativeFunction::Split => {
                                if actual == TypeId(2) && index == 1 {
                                    result = array_type(r, TypeId(2));
                                }
                                actual == TypeId(2)
                            }
                            NativeFunction::Ref => {
                                result = ref_type(r, actual);
                                true
                            }
                            _ => unreachable!(),
                        };
                        if !valid {
                            return Err(error(
                                ErrorKind::Type,
                                span(arg),
                                "native function argument type mismatch",
                            ));
                        }
                    }
                    r.native_calls.insert(*node, native);
                    result
                } else if let Some(f) = fs.get(n) {
                    if args.len() != f.params.len() {
                        return Err(error(
                            ErrorKind::Type,
                            *s,
                            format!(
                                "function `{n}` expects {} arguments, got {}",
                                f.params.len(),
                                args.len()
                            ),
                        ));
                    }
                    let (fid, result, params) = (f.id, f.result, f.params.clone());
                    let param_owns = f.param_owns.clone();
                    owned = f.result_own;
                    if owned {
                        r.own_exprs.insert(*node);
                        r.uses_own = true;
                    }
                    r.calls.insert(*node, fid);
                    for ((a, t), param_own) in args.iter().zip(params).zip(param_owns) {
                        let expectation = if param_own {
                            OwnExpectation::Owned
                        } else {
                            OwnExpectation::Value
                        };
                        let (actual, _) =
                            expression_with_ownership(a, r, sc, fs, Some(t), ret, expectation)?;
                        if actual != t {
                            return Err(error(
                                ErrorKind::Type,
                                span(a),
                                "function argument type mismatch",
                            ));
                        }
                    }
                    result
                } else {
                    match lookup_binding_in_closure(&r.active_closures, sc, n, *s) {
                        Ok(_) => {
                            let binding = resolve_binding(n, *s, None, true, r, sc)?;
                            let (params, result) = match r.type_table.get(binding.ty.0 as usize) {
                                Some(TypeDesc::Fn { params, result }) => (params.clone(), *result),
                                _ => {
                                    return Err(error(
                                        ErrorKind::Type,
                                        *s,
                                        "attempt to call a non-function value",
                                    ));
                                }
                            };
                            if args.len() != params.len() {
                                return Err(error(
                                    ErrorKind::Type,
                                    *s,
                                    format!(
                                        "function value expects {} arguments, got {}",
                                        params.len(),
                                        args.len()
                                    ),
                                ));
                            }
                            r.indirect_calls.insert(
                                *node,
                                IndirectCallInfo {
                                    callee: Some(binding.id),
                                    ty: binding.ty,
                                },
                            );
                            for (arg, ty) in args.iter().zip(params) {
                                if expression(arg, r, sc, fs, Some(ty), ret)? != ty {
                                    return Err(error(
                                        ErrorKind::Type,
                                        span(arg),
                                        "function argument type mismatch",
                                    ));
                                }
                            }
                            result
                        }
                        Err(err) if err.kind() == ErrorKind::Name => {
                            return Err(error(
                                ErrorKind::Name,
                                *s,
                                format!("unknown function `{n}`"),
                            ));
                        }
                        Err(err) => return Err(err),
                    }
                }
            }
        }
        Expr::Invoke(callee, args, s, node_id) => {
            let callee_type =
                expression_with_ownership(callee, r, sc, fs, None, ret, OwnExpectation::Any)?.0;
            let (params, result) = match r.type_table.get(callee_type.0 as usize) {
                Some(TypeDesc::Fn { params, result }) => (params.clone(), *result),
                _ => {
                    return Err(error(
                        ErrorKind::Type,
                        *s,
                        "attempt to call a non-function value",
                    ));
                }
            };
            if args.len() != params.len() {
                return Err(error(
                    ErrorKind::Type,
                    *s,
                    format!(
                        "function value expects {} arguments, got {}",
                        params.len(),
                        args.len()
                    ),
                ));
            }
            r.indirect_calls.insert(
                *node_id,
                IndirectCallInfo {
                    callee: None,
                    ty: callee_type,
                },
            );
            for (arg, ty) in args.iter().zip(params) {
                if expression(arg, r, sc, fs, Some(ty), ret)? != ty {
                    return Err(error(
                        ErrorKind::Type,
                        span(arg),
                        "function argument type mismatch",
                    ));
                }
            }
            result
        }
        Expr::Closure {
            params,
            return_type,
            body,
            node_id,
        } => {
            let (value_type, is_owned) =
                super::closure::check_closure(params, return_type, body, *node_id, r, sc, fs)?;
            owned = is_owned;
            value_type
        }
        Expr::Range(start, end, s, _) => {
            let start_type = expression(start, r, sc, fs, Some(TypeId(0)), ret)?;
            if start_type != TypeId(0) {
                return Err(error(ErrorKind::Type, *s, "range bounds must be Int"));
            }
            let end_type = expression(end, r, sc, fs, Some(TypeId(0)), ret)?;
            if end_type != TypeId(0) {
                return Err(error(ErrorKind::Type, *s, "range bounds must be Int"));
            }
            // A range is not a value: it exists only as the iterable of a
            // `for`, where the semantic layer lowers it. Reaching it here means
            // it escaped that position.
            return Err(error(
                ErrorKind::Type,
                *s,
                "a range is only valid as a for-in iterable",
            ));
        }
        Expr::Try(inner, s, _) => {
            let operand = expression(inner, r, sc, fs, None, ret)?;
            let (ok, err) = match r.type_table.get(operand.0 as usize) {
                Some(TypeDesc::Result { ok, err }) => (*ok, *err),
                _ => return Err(error(ErrorKind::Type, *s, "`?` operand must be Result")),
            };
            let function_result = ret.map(|info| info.ty).ok_or_else(|| {
                error(
                    ErrorKind::Type,
                    *s,
                    "`?` requires a Result-returning function",
                )
            })?;
            let function_err = match r.type_table.get(function_result.0 as usize) {
                Some(TypeDesc::Result { err, .. }) => *err,
                _ => {
                    return Err(error(
                        ErrorKind::Type,
                        *s,
                        "`?` requires a Result-returning function",
                    ));
                }
            };
            if err != function_err {
                return Err(error(
                    ErrorKind::Type,
                    *s,
                    "`?` error type does not match function return type",
                ));
            }
            ok
        }
        Expr::UnaryMinus(x, s) => {
            if expression(x, r, sc, fs, None, ret)? != TypeId(0) {
                return Err(error(ErrorKind::Type, *s, "unary minus requires Int"));
            }
            TypeId(0)
        }
        Expr::UnaryNot(x, s) => {
            if expression(x, r, sc, fs, None, ret)? != TypeId(1) {
                return Err(error(ErrorKind::Type, *s, "not requires Bool"));
            }
            TypeId(1)
        }
        Expr::Binary(a, o, b, s) => {
            let x = expression(a, r, sc, fs, None, ret)?;
            let y = expression(b, r, sc, fs, None, ret)?;
            match o {
                Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod if x == TypeId(0) && y == x => {
                    TypeId(0)
                }
                // Concatenation is a runtime call out to the string pool, so it
                // costs the same as `concat` and is not a fused Int add.
                Op::Add if x == TypeId(2) && y == x => TypeId(2),
                Op::Lt | Op::Le | Op::Gt | Op::Ge if x == TypeId(0) && y == x => TypeId(1),
                Op::And | Op::Or if x == TypeId(1) && y == x => TypeId(1),
                Op::Eq | Op::Ne if x == y => {
                    if deep_eq_contains_fn(r, x) {
                        return Err(error(
                            ErrorKind::Type,
                            *s,
                            "function values do not support deep equality",
                        ));
                    }
                    TypeId(1)
                }
                _ => return Err(error(ErrorKind::Type, *s, "invalid binary operands")),
            }
        }
    };
    if expected.is_some_and(|expected| expected != t) {
        return Err(error(ErrorKind::Type, span(e), "expression type mismatch"));
    }
    match own_expectation {
        OwnExpectation::Any => {}
        OwnExpectation::Value if owned => {
            return Err(error(
                ErrorKind::Type,
                span(e),
                "owned value cannot be used as a value",
            ));
        }
        OwnExpectation::Owned if !owned => {
            return Err(error(ErrorKind::Type, span(e), "expected an owned value"));
        }
        _ => {}
    }
    if let Some(i) = id(e) {
        r.expr_types.insert(i, t);
    }
    Ok((t, owned))
}

fn projection_base(
    base: &Expr,
    r: &mut ResolvedProgram,
    sc: &mut Vec<HashMap<String, Binding>>,
    fs: &HashMap<String, Signature>,
    ret: Option<ReturnInfo>,
) -> Result<(TypeId, bool), Error> {
    if let Expr::Var(name, span, node_id) = base {
        let binding = resolve_binding(name, *span, Some(*node_id), false, r, sc)?;
        r.expr_types.insert(*node_id, binding.ty);
        return Ok((binding.ty, binding.own));
    }
    Ok((expression(base, r, sc, fs, None, ret)?, false))
}

fn method_arity_error(span: Span, method: &str, expected: usize, actual: usize) -> Error {
    error(
        ErrorKind::Type,
        span,
        format!("method `{method}` expects {expected} arguments, got {actual}"),
    )
}
