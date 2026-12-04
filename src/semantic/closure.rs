use super::stmt::stmt_span;
use super::types::{
    Binding, BindingId, BindingInfo, CaptureInfo, ClosureInfo, FunctionId, ResolvedProgram,
    ReturnInfo, Signature, TypeDesc, TypeId, binding_by_id_in_closure, error, fn_type,
    lookup_binding_in_closure, mark_moved_in_closure, resolve_type,
};
use crate::parser::{BindingName, NodeId, Stmt, TypeName};
use crate::{Error, ErrorKind, Span};
use std::collections::HashMap;

pub(super) fn closure_span(
    params: &[(
        crate::parser::BindingName,
        crate::parser::TypeName,
        Span,
        NodeId,
    )],
    body: &[crate::parser::Stmt],
) -> Span {
    params
        .first()
        .map(|param| param.2)
        .or_else(|| body.first().map(stmt_span))
        .unwrap_or(Span {
            start: 0,
            end: 0,
            position: crate::Position { line: 1, column: 1 },
        })
}

fn checked_binding(binding: Binding, name: &str, span: Span) -> Result<Binding, Error> {
    if binding.dropped {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("variable `{name}` has been dropped"),
        ));
    }
    if binding.own && binding.moved {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("variable `{name}` has been moved"),
        ));
    }
    Ok(binding)
}

fn add_capture(
    r: &mut ResolvedProgram,
    sc: &mut [HashMap<String, Binding>],
    active_index: usize,
    name: &str,
    source: Binding,
) -> Result<Binding, Error> {
    let closure_id = r.active_closures[active_index].id;
    if let Some(capture) = r.active_closures[active_index]
        .captures
        .iter()
        .find(|capture| capture.source == source.id)
        .cloned()
    {
        return r.active_closures[active_index]
            .capture_bindings
            .get(&capture.name)
            .copied()
            .ok_or_else(|| {
                error(
                    ErrorKind::Compile,
                    Span {
                        start: 0,
                        end: 0,
                        position: crate::Position { line: 1, column: 1 },
                    },
                    "semantic invariant failed: missing capture binding",
                )
            });
    }
    let binding_id = BindingId(r.bindings.len());
    r.bindings.push(BindingInfo {
        mutable: false,
        function: Some(closure_id),
        ty: source.ty,
        own: source.own,
    });
    let slot = r.active_closures[active_index].captures.len();
    r.active_closures[active_index].captures.push(CaptureInfo {
        source: source.id,
        binding: binding_id,
        name: name.to_owned(),
        ty: source.ty,
        own: source.own,
        slot,
    });
    let binding = Binding {
        id: binding_id,
        ty: source.ty,
        mutable: false,
        dropped: false,
        own: source.own,
        moved: false,
    };
    r.active_closures[active_index]
        .capture_bindings
        .insert(name.to_owned(), binding);
    if source.own {
        r.uses_own = true;
        mark_moved_in_closure(r.active_closures.as_mut_slice(), sc, name, source.id);
    }
    Ok(binding)
}

pub(super) fn resolve_binding(
    name: &str,
    span: Span,
    node_id: Option<NodeId>,
    move_owned: bool,
    r: &mut ResolvedProgram,
    sc: &mut [HashMap<String, Binding>],
) -> Result<Binding, Error> {
    let source = lookup_binding_in_closure(&r.active_closures, sc, name, span)?;
    let mut binding = source;
    let mut captured = false;
    if let Some(active_index) = r.active_closures.len().checked_sub(1) {
        let closure_id = r.active_closures[active_index].id;
        let source_function = r.bindings.get(source.id.0).and_then(|info| info.function);
        if source_function != Some(closure_id) {
            binding = add_capture(r, sc, active_index, name, source)?;
            captured = true;
        }
    }
    binding = checked_binding(binding, name, span)?;
    if move_owned && binding.own && !captured {
        mark_moved_in_closure(r.active_closures.as_mut_slice(), sc, name, binding.id);
        binding.moved = true;
    }
    if let Some(node_id) = node_id {
        r.references.insert(node_id, binding.id);
        if binding.own {
            r.own_exprs.insert(node_id);
            r.uses_own = true;
        }
    }
    Ok(binding)
}

pub(super) fn function_value_type(
    name: &str,
    span: Span,
    node_id: NodeId,
    r: &mut ResolvedProgram,
    fs: &HashMap<String, Signature>,
) -> Result<TypeId, Error> {
    let signature = fs
        .get(name)
        .ok_or_else(|| error(ErrorKind::Name, span, format!("unknown function `{name}`")))?;
    if signature.result_own || signature.param_owns.iter().any(|own| *own) {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("function `{name}` with own parameters or result cannot be used as a value"),
        ));
    }
    let value_type = fn_type(r, signature.params.clone(), signature.result);
    r.function_value_types[signature.id.0] = value_type;
    r.function_refs.insert(node_id, signature.id);
    Ok(value_type)
}

pub(super) fn deep_eq_contains_fn(r: &ResolvedProgram, ty: TypeId) -> bool {
    match r.type_table.get(ty.0 as usize) {
        Some(TypeDesc::Fn { .. }) => true,
        Some(TypeDesc::Array(item)) => deep_eq_contains_fn(r, *item),
        Some(TypeDesc::Result { ok, err }) => {
            deep_eq_contains_fn(r, *ok) || deep_eq_contains_fn(r, *err)
        }
        Some(TypeDesc::Option(item)) => deep_eq_contains_fn(r, *item),
        Some(TypeDesc::Record(record)) => r.record_layouts[record.0 as usize]
            .fields
            .iter()
            .any(|field| deep_eq_contains_fn(r, field.ty)),
        Some(TypeDesc::Ref(_) | TypeDesc::WeakRef(_)) => false,
        _ => false,
    }
}

pub(super) fn check_closure(
    params: &[(BindingName, TypeName, Span, NodeId)],
    return_type: &TypeName,
    body: &[Stmt],
    node_id: NodeId,
    r: &mut ResolvedProgram,
    sc: &mut Vec<HashMap<String, Binding>>,
    fs: &HashMap<String, Signature>,
) -> Result<(TypeId, bool), Error> {
    let mut param_types = Vec::with_capacity(params.len());
    let mut param_names = std::collections::HashSet::new();
    for (binding, ty, parameter_span, _) in params {
        if binding.own.is_some() {
            return Err(error(
                ErrorKind::Type,
                *parameter_span,
                "closure parameters cannot be own",
            ));
        }
        if !param_names.insert(binding.name.clone()) {
            return Err(error(
                ErrorKind::Name,
                *parameter_span,
                "duplicate parameter",
            ));
        }
        param_types
            .push(resolve_type(ty, r).ok_or_else(|| {
                error(ErrorKind::Name, *parameter_span, "unknown parameter type")
            })?);
    }
    let closure_span = closure_span(params, body);
    let result = resolve_type(return_type, r)
        .ok_or_else(|| error(ErrorKind::Name, closure_span, "unknown closure return type"))?;
    let value_type = fn_type(r, param_types.clone(), result);
    let template = FunctionId(r.function_types.len());
    r.function_types.push((param_types.clone(), result));
    r.function_param_owns.push(vec![false; params.len()]);
    r.function_result_owns.push(false);
    r.function_value_types.push(value_type);
    r.functions.insert(node_id, template);

    let scope_index = sc.len();
    sc.push(HashMap::new());
    r.active_closures.push(super::types::ActiveClosure {
        id: template,
        scope_index,
        captures: Vec::new(),
        capture_bindings: HashMap::new(),
    });
    for ((binding, _, _, node), ty) in params.iter().zip(param_types) {
        let binding_id = BindingId(r.bindings.len());
        r.bindings.push(BindingInfo {
            mutable: false,
            function: Some(template),
            ty,
            own: false,
        });
        r.declarations.insert(*node, binding_id);
        sc.last_mut().unwrap().insert(
            binding.name.clone(),
            Binding {
                id: binding_id,
                ty,
                mutable: false,
                dropped: false,
                own: false,
                moved: false,
            },
        );
    }
    let body_result = super::stmt::statements(
        body,
        r,
        sc,
        fs,
        Some(ReturnInfo {
            ty: result,
            own: false,
        }),
        0,
        Some(template),
    );
    sc.pop();
    let mut captures = r.active_closures.pop().unwrap().captures;
    body_result?;
    if !super::control::always_returns(body) {
        return Err(error(
            ErrorKind::Type,
            closure_span,
            "closure may finish without returning a value",
        ));
    }

    if let Some(parent_index) = r.active_closures.len().checked_sub(1) {
        let parent_id = r.active_closures[parent_index].id;
        for capture in &mut captures {
            let belongs_to_parent = r.bindings[capture.source.0].function == Some(parent_id);
            if !belongs_to_parent {
                let source = binding_by_id_in_closure(&r.active_closures, sc, capture.source)
                    .ok_or_else(|| {
                        error(
                            ErrorKind::Compile,
                            closure_span,
                            "semantic invariant failed: missing nested capture source",
                        )
                    })?;
                let parent_capture = add_capture(r, sc, parent_index, &capture.name, source)?;
                capture.source = parent_capture.id;
            }
        }
    }
    let owned = captures.iter().any(|capture| capture.own);
    if owned {
        r.own_exprs.insert(node_id);
        r.uses_own = true;
    }
    r.closures.insert(
        node_id,
        ClosureInfo {
            template,
            captures,
            body: body.to_vec(),
            params: params.to_vec(),
            value_type,
            span: closure_span,
        },
    );
    Ok((value_type, owned))
}
