use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    Error, ErrorKind, Position, lexer,
    parser::{self, Stmt},
};

use super::Module;

pub(super) fn load(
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
                Stmt::Match { arms, .. } => {
                    for arm in arms {
                        if let Some(span) = nested(&arm.body) {
                            return Some(span);
                        }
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
            Stmt::Match { arms, .. } => arms.iter().find_map(|arm| nested(&arm.body)),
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

pub(super) fn attach_source_path(
    mut error: Error,
    source_ranges: &[(usize, usize, PathBuf)],
) -> Error {
    if let Some((_, _, path)) = source_ranges
        .iter()
        .find(|(start, end, _)| (*start..=*end).contains(&error.span().start))
    {
        error.message = format!("{}: {}", path.display(), error.message);
    }
    error
}

pub(super) fn resolve_import(from: &Path, import: &str) -> Option<PathBuf> {
    if !import.starts_with("./") && !import.starts_with("../") {
        return None;
    }
    let path = Path::new(import);
    if path.is_absolute() || path.extension().is_none_or(|ext| ext != "rua") {
        return None;
    }
    Some(from.parent()?.join(path))
}

pub(super) fn function_names(statements: &[Stmt]) -> HashSet<String> {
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
