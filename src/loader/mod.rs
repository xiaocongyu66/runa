use std::{collections::HashMap, fs, path::Path};

use crate::{
    Error, ErrorKind, Position, Program, compiler,
    parser::{ImportName, Stmt},
    semantic,
};

mod link;
mod rewrite;

use link::{attach_source_path, function_names, load, resolve_import};
use rewrite::{rewrite_statement, shift_spans};

pub(super) struct Module {
    pub(super) path: std::path::PathBuf,
    pub(super) source_len: usize,
    pub(super) source_lines: usize,
    pub(super) statements: Vec<Stmt>,
    pub(super) imports: Vec<(String, Vec<ImportName>, crate::Span, crate::Span)>,
    pub(super) exports: std::collections::HashSet<String>,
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
        let prefix = if module.path == root_path {
            String::new()
        } else {
            format!("m{module_index}")
        };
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
