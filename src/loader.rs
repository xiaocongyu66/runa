use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    Error, ErrorKind, Position, Program, compiler, lexer,
    parser::{self, Expr, ImportName, NodeId, Stmt},
    semantic,
};

struct Module {
    path: PathBuf,
    source_len: usize,
    source_lines: usize,
    statements: Vec<Stmt>,
    imports: Vec<(String, Vec<ImportName>, crate::Span, crate::Span)>,
    exports: HashSet<String>,
}

pub(crate) fn compile_file(path: &Path) -> Result<Program, Error> {
    if path.extension().is_none_or(|extension| extension != "rua") {
        return Err(Error::at(
            ErrorKind::Compile,
            Position { line: 1, column: 1 },
            "Runa module files must use the .rua extension",
        ));
    }
    let root = fs::canonicalize(path).map_err(|error| {
        Error::at(
            ErrorKind::Compile,
            Position { line: 1, column: 1 },
            format!("{}: {error}", path.display()),
        )
    })?;
    let mut modules = Vec::new();
    let mut complete = HashMap::new();
    let mut loading = Vec::new();
    load(&root, &mut modules, &mut complete, &mut loading)?;
    let root_index = complete[&root];
    let root_module = modules.remove(root_index);
    modules.push(root_module);
    let mut flat = Vec::new();
    let mut next_node = 0;
    let mut source_offset = 0usize;
    let mut line_offset = 0usize;
    let mut source_ranges = Vec::new();
    let module_prefixes = modules
        .iter()
        .enumerate()
        .map(|(index, module)| (module.path.clone(), format!("m{index}")))
        .collect::<HashMap<_, _>>();
    let root_path = root.clone();
    if modules.len() == 1 {
        let statements = modules.pop().unwrap().statements;
        let resolved = semantic::check(&statements)?;
        return compiler::compile(statements, resolved, true);
    }
    for (module_index, module) in modules.iter().enumerate() {
        let prefix = format!("m{module_index}");
        let local_functions = function_names(&module.statements);
        let module_source_offset = source_offset;
        let module_line_offset = line_offset;
        source_ranges.push((
            source_offset,
            source_offset + module.source_len,
            module.path.clone(),
        ));
        source_offset += module.source_len + 1;
        line_offset += module.source_lines + 1;
        let imports = module
            .imports
            .iter()
            .flat_map(|(target, names, span, path_span)| {
                let target_path = resolve_import(&module.path, target)
                    .and_then(|path| fs::canonicalize(path).ok());
                let target_module = target_path
                    .and_then(|path| modules.iter().find(|candidate| candidate.path == path));
                names
                    .iter()
                    .map(move |name| (name, *span, *path_span, target_module))
            })
            .collect::<Vec<_>>();
        let mut aliases = HashMap::new();
        for (name, _span, path_span, target) in imports {
            let Some(target) = target else {
                return Err(Error::at_span(
                    ErrorKind::Compile,
                    path_span,
                    format!("module `{}` was not loaded", module.path.display()),
                ));
            };
            if !target.exports.contains(&name.imported) {
                return Err(Error::at_span(
                    ErrorKind::Name,
                    name.imported_span,
                    format!(
                        "module `{}` does not export `{}`",
                        target.path.display(),
                        name.imported
                    ),
                ));
            }
            if local_functions.contains(&name.local) {
                return Err(Error::at_span(
                    ErrorKind::Name,
                    name.local_span,
                    format!(
                        "import name `{}` conflicts with a local function",
                        name.local
                    ),
                ));
            }
            if aliases
                .insert(
                    name.local.clone(),
                    format!("{}__{}", module_prefixes[&target.path], name.imported),
                )
                .is_some()
            {
                return Err(Error::at_span(
                    ErrorKind::Name,
                    name.local_span,
                    format!("import name `{}` is duplicated", name.local),
                ));
            }
        }
        for mut statement in module.statements.clone() {
            if matches!(statement, Stmt::Import { .. }) {
                continue;
            }
            if module.path != root_path
                && !matches!(statement, Stmt::Function { .. } | Stmt::ExportFn { .. })
            {
                return Err(Error::at(
                    ErrorKind::Compile,
                    Position { line: 1, column: 1 },
                    format!(
                        "dependency module `{}` may only declare functions",
                        module.path.display()
                    ),
                ));
            }
            shift_spans(&mut statement, module_source_offset, module_line_offset);
            rewrite_statement(
                &mut statement,
                &prefix,
                &local_functions,
                &aliases,
                &mut next_node,
            );
            flat.push(statement);
        }
    }
    let resolved =
        semantic::check(&flat).map_err(|error| attach_source_path(error, &source_ranges))?;
    compiler::compile(flat, resolved, true)
        .map_err(|error| attach_source_path(error, &source_ranges))
}

fn load(
    path: &Path,
    modules: &mut Vec<Module>,
    complete: &mut HashMap<PathBuf, usize>,
    loading: &mut Vec<PathBuf>,
) -> Result<(), Error> {
    let path = fs::canonicalize(path).map_err(|error| {
        Error::at(
            ErrorKind::Compile,
            Position { line: 1, column: 1 },
            format!("{}: {error}", path.display()),
        )
    })?;
    if complete.contains_key(&path) {
        return Ok(());
    }
    if let Some(start) = loading.iter().position(|item| item == &path) {
        let mut chain = loading[start..]
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>();
        chain.push(path.display().to_string());
        return Err(Error::at(
            ErrorKind::Compile,
            Position { line: 1, column: 1 },
            format!("module cycle: {}", chain.join(" -> ")),
        ));
    }
    loading.push(path.clone());
    let source = fs::read_to_string(&path).map_err(|error| {
        Error::at(
            ErrorKind::Compile,
            Position { line: 1, column: 1 },
            format!("{}: {error}", path.display()),
        )
    })?;
    let source_len = source.len();
    let source_lines = source.lines().count().saturating_sub(1);
    let tokens = lexer::scan(&source).map_err(|mut error| {
        error.message = format!("{}: {}", path.display(), error.message);
        error
    })?;
    let statements = parser::parse(tokens).map_err(|mut error| {
        error.message = format!("{}: {}", path.display(), error.message);
        error
    })?;
    validate_module_top_level(&statements, &path)?;
    let mut imports = Vec::new();
    let mut exports = HashSet::new();
    for statement in &statements {
        match statement {
            Stmt::Import {
                path: target,
                names,
                span,
                path_span,
                ..
            } => imports.push((target.clone(), names.clone(), *span, *path_span)),
            Stmt::ExportFn { function, span } => {
                let Stmt::Function { name, .. } = function.as_ref() else {
                    unreachable!()
                };
                if !exports.insert(name.clone()) {
                    return Err(Error::at_span(
                        ErrorKind::Name,
                        *span,
                        format!("function `{name}` is exported more than once"),
                    ));
                }
            }
            _ => {}
        }
    }
    for (target, _, _span, path_span) in &imports {
        let target_path = resolve_import(&path, target).ok_or_else(|| {
            Error::at_span(
                ErrorKind::Compile,
                *path_span,
                format!("invalid relative module path `{target}`"),
            )
        })?;
        load(&target_path, modules, complete, loading)?;
    }
    loading.pop();
    let id = modules.len();
    modules.push(Module {
        path: path.clone(),
        source_len,
        source_lines,
        statements,
        imports,
        exports,
    });
    complete.insert(path, id);
    Ok(())
}

fn validate_module_top_level(statements: &[Stmt], path: &Path) -> Result<(), Error> {
    fn nested(statements: &[Stmt]) -> Option<crate::Span> {
        for statement in statements {
            match statement {
                Stmt::Import { span, .. } | Stmt::ExportFn { span, .. } => return Some(*span),
                Stmt::If(_, yes, no, _) => {
                    if let Some(span) =
                        nested(yes).or_else(|| no.as_ref().and_then(|branch| nested(branch)))
                    {
                        return Some(span);
                    }
                }
                Stmt::While(_, body, _) | Stmt::Block(body) => {
                    if let Some(span) = nested(body) {
                        return Some(span);
                    }
                }
                Stmt::Function { body, .. } => {
                    if let Some(span) = nested(body) {
                        return Some(span);
                    }
                }
                _ => {}
            }
        }
        None
    }
    for statement in statements {
        if matches!(statement, Stmt::Import { .. } | Stmt::ExportFn { .. }) {
            continue;
        }
        let invalid = match statement {
            Stmt::Function { body, .. } => nested(body),
            Stmt::If(_, yes, no, _) => {
                nested(yes).or_else(|| no.as_ref().and_then(|branch| nested(branch)))
            }
            Stmt::While(_, body, _) | Stmt::Block(body) => nested(body),
            _ => None,
        };
        if let Some(span) = invalid {
            return Err(Error::at_span(
                ErrorKind::Compile,
                span,
                format!(
                    "import/export declarations must be at module top level in {}",
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

fn attach_source_path(mut error: Error, source_ranges: &[(usize, usize, PathBuf)]) -> Error {
    if let Some((_, _, path)) = source_ranges
        .iter()
        .find(|(start, end, _)| (*start..=*end).contains(&error.span().start))
    {
        error.message = format!("{}: {}", path.display(), error.message);
    }
    error
}

fn shift_position(position: &mut Position, lines: usize) {
    position.line += lines;
}

fn shift_span(span: &mut crate::Span, byte_offset: usize, lines: usize) {
    span.start += byte_offset;
    span.end += byte_offset;
    shift_position(&mut span.position, lines);
}

fn shift_expr_spans(expr: &mut Expr, byte_offset: usize, lines: usize) {
    match expr {
        Expr::Int(_, span) | Expr::Bool(_, span) | Expr::Str(_, span) | Expr::Var(_, span, _) => {
            shift_span(span, byte_offset, lines)
        }
        Expr::UnaryMinus(inner, span) | Expr::UnaryNot(inner, span) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(inner, byte_offset, lines);
        }
        Expr::Binary(left, _, right, span) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(left, byte_offset, lines);
            shift_expr_spans(right, byte_offset, lines);
        }
        Expr::Call(_, args, span, _) => {
            shift_span(span, byte_offset, lines);
            for arg in args {
                shift_expr_spans(arg, byte_offset, lines);
            }
        }
    }
}

fn shift_spans(statement: &mut Stmt, byte_offset: usize, lines: usize) {
    match statement {
        Stmt::Import {
            span,
            path_span,
            names,
            ..
        } => {
            shift_span(span, byte_offset, lines);
            shift_span(path_span, byte_offset, lines);
            for name in names {
                shift_span(&mut name.imported_span, byte_offset, lines);
                shift_span(&mut name.local_span, byte_offset, lines);
            }
        }
        Stmt::ExportFn { function, span } => {
            shift_span(span, byte_offset, lines);
            shift_spans(function, byte_offset, lines);
        }
        Stmt::Let(_, expr, span, _, _, _) | Stmt::Assign(_, expr, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(expr, byte_offset, lines);
        }
        Stmt::Print(expr, span) | Stmt::Return(expr, span) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(expr, byte_offset, lines);
        }
        Stmt::Function {
            name_span,
            params,
            body,
            span,
            ..
        } => {
            shift_span(name_span, byte_offset, lines);
            shift_span(span, byte_offset, lines);
            for (_, _, span, _) in params {
                shift_span(span, byte_offset, lines);
            }
            for child in body {
                shift_spans(child, byte_offset, lines);
            }
        }
        Stmt::If(condition, yes, no, span) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(condition, byte_offset, lines);
            for child in yes {
                shift_spans(child, byte_offset, lines);
            }
            if let Some(no) = no {
                for child in no {
                    shift_spans(child, byte_offset, lines);
                }
            }
        }
        Stmt::While(condition, body, span) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(condition, byte_offset, lines);
            for child in body {
                shift_spans(child, byte_offset, lines);
            }
        }
        Stmt::Block(body) => {
            for child in body {
                shift_spans(child, byte_offset, lines);
            }
        }
        Stmt::Break(position) | Stmt::Continue(position) => shift_position(position, lines),
    }
}

fn resolve_import(from: &Path, import: &str) -> Option<PathBuf> {
    if !import.starts_with("./") && !import.starts_with("../") {
        return None;
    }
    let path = Path::new(import);
    if path.is_absolute() || path.extension().is_none_or(|ext| ext != "rua") {
        return None;
    }
    Some(from.parent()?.join(path))
}

fn function_names(statements: &[Stmt]) -> HashSet<String> {
    statements
        .iter()
        .filter_map(|statement| match statement {
            Stmt::Function { name, .. } => Some(name.clone()),
            Stmt::ExportFn { function, .. } => {
                if let Stmt::Function { name, .. } = function.as_ref() {
                    Some(name.clone())
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect()
}

fn rewrite_statement(
    statement: &mut Stmt,
    prefix: &str,
    locals: &HashSet<String>,
    aliases: &HashMap<String, String>,
    next_node: &mut usize,
) {
    match statement {
        Stmt::ExportFn { function, .. } => {
            rewrite_statement(function, prefix, locals, aliases, next_node)
        }
        Stmt::Function {
            name,
            function_id,
            params,
            body,
            ..
        } => {
            *name = format!("{prefix}__{name}");
            rewrite_id(function_id, next_node);
            for (_, _, _, id) in params {
                rewrite_id(id, next_node);
            }
            for child in body {
                rewrite_statement(child, prefix, locals, aliases, next_node);
            }
        }
        Stmt::Let(_, value, _, _, _, id) => {
            rewrite_id(id, next_node);
            rewrite_expr(value, prefix, locals, aliases, next_node);
        }
        Stmt::Assign(_, value, _, id) => {
            rewrite_id(id, next_node);
            rewrite_expr(value, prefix, locals, aliases, next_node);
        }
        Stmt::Print(value, _) | Stmt::Return(value, _) => {
            rewrite_expr(value, prefix, locals, aliases, next_node)
        }
        Stmt::If(condition, yes, no, _) => {
            rewrite_expr(condition, prefix, locals, aliases, next_node);
            for child in yes {
                rewrite_statement(child, prefix, locals, aliases, next_node);
            }
            if let Some(no) = no {
                for child in no {
                    rewrite_statement(child, prefix, locals, aliases, next_node);
                }
            }
        }
        Stmt::While(condition, body, _) => {
            rewrite_expr(condition, prefix, locals, aliases, next_node);
            for child in body {
                rewrite_statement(child, prefix, locals, aliases, next_node);
            }
        }
        Stmt::Block(body) => {
            for child in body {
                rewrite_statement(child, prefix, locals, aliases, next_node);
            }
        }
        Stmt::Import { .. } | Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

fn rewrite_expr(
    expr: &mut Expr,
    prefix: &str,
    locals: &HashSet<String>,
    aliases: &HashMap<String, String>,
    next_node: &mut usize,
) {
    match expr {
        Expr::Call(name, args, _, id) => {
            *name = aliases.get(name).cloned().unwrap_or_else(|| {
                if locals.contains(name) {
                    format!("{prefix}__{name}")
                } else {
                    name.clone()
                }
            });
            rewrite_id(id, next_node);
            for arg in args {
                rewrite_expr(arg, prefix, locals, aliases, next_node);
            }
        }
        Expr::Var(_, _, id) => rewrite_id(id, next_node),
        Expr::UnaryMinus(inner, _) | Expr::UnaryNot(inner, _) => {
            rewrite_expr(inner, prefix, locals, aliases, next_node)
        }
        Expr::Binary(left, _, right, _) => {
            rewrite_expr(left, prefix, locals, aliases, next_node);
            rewrite_expr(right, prefix, locals, aliases, next_node);
        }
        Expr::Int(_, _) | Expr::Bool(_, _) | Expr::Str(_, _) => {}
    }
}

fn rewrite_id(id: &mut NodeId, next: &mut usize) {
    id.0 = *next;
    *next += 1;
}
