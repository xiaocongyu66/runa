mod closure;
mod control;
mod expr;
mod stmt;
#[cfg(test)]
mod tests;
mod types;

pub(crate) use control::{always_returns, terminates};
pub(crate) use expr::expression_node_id;
pub(crate) use types::{
    BindingId, BindingInfo, ClosureInfo, FunctionId, MutationProjection, NativeFunction,
    ResolvedProgram, ReturnInfo,
};
pub use types::{RecordFieldLayout, RecordId, RecordLayout, TypeDesc, TypeId};

use crate::parser::{Stmt, TypeName};
use crate::{Error, ErrorKind, Span};
use std::collections::HashMap;
use stmt::{statements, stmt_span};
use types::{Binding, Signature, error, fn_type, resolve_type};

pub(crate) fn check(stmts: &[Stmt]) -> Result<ResolvedProgram, Error> {
    fn type_name_mentions(ty: &TypeName, name: &str) -> bool {
        match ty {
            TypeName::Named(candidate) => candidate == name,
            TypeName::Array(item)
            | TypeName::Ref(item)
            | TypeName::WeakRef(item)
            | TypeName::Option(item) => type_name_mentions(item, name),
            TypeName::Result(ok, err) => {
                type_name_mentions(ok, name) || type_name_mentions(err, name)
            }
            TypeName::Fn(params, result) => {
                params.iter().any(|param| type_name_mentions(param, name))
                    || type_name_mentions(result, name)
            }
            TypeName::Int | TypeName::Bool | TypeName::String => false,
        }
    }

    fn find_import(statements: &[Stmt]) -> Option<Span> {
        for statement in statements {
            match statement {
                Stmt::Import { span, .. } => return Some(*span),
                Stmt::ExportFn { function, .. } => {
                    if let Stmt::Function { body, .. } = function.as_ref()
                        && let Some(span) = find_import(body)
                    {
                        return Some(span);
                    }
                }
                Stmt::Function { body, .. } | Stmt::While(_, body, _) | Stmt::Block(body) => {
                    if let Some(span) = find_import(body) {
                        return Some(span);
                    }
                }
                Stmt::If(_, then_branch, else_branch, _) => {
                    if let Some(span) = find_import(then_branch)
                        .or_else(|| else_branch.as_ref().and_then(|body| find_import(body)))
                    {
                        return Some(span);
                    }
                }
                Stmt::Match { arms, .. } => {
                    for arm in arms {
                        if let Some(span) = find_import(&arm.body) {
                            return Some(span);
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }
    if let Some(span) = find_import(stmts) {
        return Err(error(
            ErrorKind::Compile,
            span,
            "`import` requires file-based compilation",
        ));
    }
    let mut r = ResolvedProgram {
        bindings: vec![],
        references: HashMap::new(),
        declarations: HashMap::new(),
        functions: HashMap::new(),
        calls: HashMap::new(),
        native_calls: HashMap::new(),
        main_function: None,
        type_table: vec![TypeDesc::Int, TypeDesc::Bool, TypeDesc::String],
        record_layouts: vec![],
        function_types: Vec::new(),
        function_param_owns: Vec::new(),
        function_result_owns: Vec::new(),
        function_value_types: Vec::new(),
        closures: HashMap::new(),
        function_refs: HashMap::new(),
        indirect_calls: HashMap::new(),
        active_closures: Vec::new(),
        own_exprs: std::collections::HashSet::new(),
        uses_own: false,
        expr_types: HashMap::new(),
        record_literal_fields: HashMap::new(),
        mutation_paths: HashMap::new(),
    };
    let decls: Vec<_> = stmts
        .iter()
        .filter_map(|s| {
            if let Stmt::TypeDecl(d) = s {
                Some(d)
            } else {
                None
            }
        })
        .collect();
    for d in &decls {
        if r.record_layouts.iter().any(|x| x.name == d.name) {
            return Err(error(ErrorKind::Name, d.name_span, "duplicate type"));
        }
        r.record_layouts.push(RecordLayout {
            name: d.name.clone(),
            fields: vec![],
        });
    }
    // Reserve nominal record type IDs before building fields.
    r.type_table
        .extend((0..decls.len()).map(|i| TypeDesc::Record(RecordId(i as u32))));
    for (ri, d) in decls.iter().enumerate() {
        for (name, sp, tn) in &d.fields {
            if r.record_layouts[ri].fields.iter().any(|f| f.name == *name) {
                return Err(error(ErrorKind::Name, *sp, "duplicate record field"));
            }
            let ty = resolve_type(tn, &mut r)
                .ok_or_else(|| error(ErrorKind::Name, *sp, "unknown record type"))?;
            if type_name_mentions(tn, &d.name) {
                return Err(error(ErrorKind::Type, *sp, "recursive record type"));
            }
            r.record_layouts[ri].fields.push(RecordFieldLayout {
                name: name.clone(),
                ty,
            });
        }
    }
    let mut funcs = HashMap::<String, Signature>::new();
    for s in stmts {
        let f = match s {
            Stmt::ExportFn { function, .. } => function.as_ref(),
            x => x,
        };
        if let Stmt::Function {
            name,
            name_span,
            function_id,
            params,
            return_type,
            return_own,
            ..
        } = f
        {
            if name == "Ok" || name == "Err" {
                return Err(error(
                    ErrorKind::Name,
                    *name_span,
                    "`Ok` and `Err` are reserved Result constructors",
                ));
            }
            if funcs.contains_key(name) {
                return Err(error(
                    ErrorKind::Name,
                    *name_span,
                    format!("function `{name}` is already defined"),
                ));
            }
            let id = FunctionId(r.function_types.len());
            r.functions.insert(*function_id, id);
            let param_types: Vec<TypeId> = params
                .iter()
                .map(|x| {
                    resolve_type(&x.1, &mut r)
                        .ok_or_else(|| error(ErrorKind::Name, x.2, "unknown parameter type"))
                })
                .collect::<Result<_, _>>()?;
            let result = resolve_type(return_type, &mut r)
                .ok_or_else(|| error(ErrorKind::Name, *name_span, "unknown return type"))?;
            let param_owns = params
                .iter()
                .map(|param| param.0.own.is_some())
                .collect::<Vec<_>>();
            let result_own = return_own.is_some();
            r.uses_own |= result_own || param_owns.iter().any(|own| *own);
            let function_index = id.0;
            r.function_types.push((param_types.clone(), result));
            r.function_param_owns.push(param_owns.clone());
            r.function_result_owns.push(result_own);
            r.function_value_types.push(TypeId(0));
            if function_index != r.function_types.len() - 1 {
                return Err(error(
                    ErrorKind::Compile,
                    *name_span,
                    "function type table order mismatch",
                ));
            }
            funcs.insert(
                name.clone(),
                Signature {
                    id,
                    params: param_types,
                    param_owns,
                    result,
                    result_own,
                    span: *name_span,
                },
            );
        }
    }
    if let Some(main) = funcs.get("main") {
        if !main.params.is_empty()
            || main.result_own
            || !matches!(
                r.type_table.get(main.result.0 as usize),
                Some(TypeDesc::Result { .. })
            )
        {
            return Err(error(
                ErrorKind::Type,
                main.span,
                "`main` must have no parameters and return Result<T, E>",
            ));
        }
        r.main_function = Some(main.id);
    }
    let mut scopes = vec![HashMap::new()];
    if r.main_function.is_some() {
        for statement in stmts {
            if !matches!(
                statement,
                Stmt::Function { .. }
                    | Stmt::ExportFn { .. }
                    | Stmt::Import { .. }
                    | Stmt::TypeDecl(_)
            ) {
                return Err(error(
                    ErrorKind::Compile,
                    stmt_span(statement),
                    "entry module with `main` cannot contain top-level statements",
                ));
            }
        }
    } else {
        let top_level = stmts
            .iter()
            .filter(|statement| {
                !matches!(
                    statement,
                    Stmt::Function { .. }
                        | Stmt::ExportFn { .. }
                        | Stmt::Import { .. }
                        | Stmt::TypeDecl(_)
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        statements(&top_level, &mut r, &mut scopes, &funcs, None, 0, None)?;
    }
    for s in stmts {
        let f = match s {
            Stmt::ExportFn { function, .. } => function.as_ref(),
            x => x,
        };
        if let Stmt::Function {
            name,
            function_id,
            params,
            return_type,
            return_own,
            body,
            ..
        } = f
        {
            let ret = resolve_type(return_type, &mut r)
                .ok_or_else(|| error(ErrorKind::Name, funcs[name].span, "unknown return type"))?;
            let fid = r.function_id(*function_id);
            let mut sc = vec![HashMap::new()];
            for (binding_name, ty, sp, node) in params {
                if sc[0].contains_key(&binding_name.name) {
                    return Err(error(ErrorKind::Name, *sp, "duplicate parameter"));
                }
                let t = resolve_type(ty, &mut r)
                    .ok_or_else(|| error(ErrorKind::Name, *sp, "unknown parameter type"))?;
                let own = binding_name.own.is_some();
                let bid = BindingId(r.bindings.len());
                r.bindings.push(BindingInfo {
                    mutable: false,
                    function: fid,
                    ty: t,
                    own,
                });
                r.declarations.insert(*node, bid);
                sc[0].insert(
                    binding_name.name.clone(),
                    Binding {
                        id: bid,
                        ty: t,
                        mutable: false,
                        dropped: false,
                        own,
                        moved: false,
                    },
                );
            }
            let return_info = ReturnInfo {
                ty: ret,
                own: return_own.is_some(),
            };
            statements(body, &mut r, &mut sc, &funcs, Some(return_info), 0, fid)?;
            if !always_returns(body) {
                return Err(error(
                    ErrorKind::Type,
                    funcs[name].span,
                    format!("function `{name}` may finish without returning a value"),
                ));
            }
        }
    }
    if !r.closures.is_empty()
        || !r.function_refs.is_empty()
        || r.type_table
            .iter()
            .any(|ty| matches!(ty, TypeDesc::Fn { .. }))
    {
        let mut signatures = funcs.values_mut().collect::<Vec<_>>();
        signatures.sort_by_key(|signature| signature.id.0);
        for signature in signatures {
            let value_type = fn_type(&mut r, signature.params.clone(), signature.result);
            r.function_value_types[signature.id.0] = value_type;
        }
    }
    Ok(r)
}
