use std::collections::HashMap;

use crate::parser::{Expr, NodeId, Op, Stmt, TypeName};
use crate::{Error, ErrorKind, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    Int,
    Bool,
    String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BindingId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FunctionId(pub usize);

#[derive(Clone, Copy)]
struct Binding {
    id: BindingId,
    ty: Type,
    mutable: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct BindingInfo {
    pub mutable: bool,
    pub function: Option<FunctionId>,
}

pub(crate) struct ResolvedProgram {
    pub bindings: Vec<BindingInfo>,
    pub references: HashMap<NodeId, BindingId>,
    pub declarations: HashMap<NodeId, BindingId>,
    pub functions: HashMap<NodeId, FunctionId>,
    pub calls: HashMap<NodeId, FunctionId>,
}

impl ResolvedProgram {
    pub fn binding(&self, id: BindingId) -> Option<BindingInfo> {
        self.bindings.get(id.0).copied()
    }

    pub fn function_id(&self, node_id: NodeId) -> Option<FunctionId> {
        self.functions.get(&node_id).copied()
    }
}

#[derive(Clone)]
struct Signature {
    id: FunctionId,
    params: Vec<Type>,
    result: Type,
    span: Span,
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
            Stmt::If(_, then_branch, else_branch, _) => {
                if let Some(span) = find_import(then_branch)
                    .or_else(|| else_branch.as_ref().and_then(|branch| find_import(branch)))
                {
                    return Some(span);
                }
            }
            Stmt::While(_, body, _) | Stmt::Block(body) => {
                if let Some(span) = find_import(body) {
                    return Some(span);
                }
            }
            Stmt::Function { body, .. } => {
                if let Some(span) = find_import(body) {
                    return Some(span);
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn check(statements: &[Stmt]) -> Result<ResolvedProgram, Error> {
    if let Some(span) = find_import(statements) {
        return Err(Error::at_span(
            ErrorKind::Compile,
            span,
            "`import` requires file-based compilation",
        ));
    }
    let mut resolved = ResolvedProgram {
        bindings: Vec::new(),
        references: HashMap::new(),
        declarations: HashMap::new(),
        functions: HashMap::new(),
        calls: HashMap::new(),
    };
    let mut functions = HashMap::new();
    for statement in statements {
        let function_stmt = match statement {
            Stmt::ExportFn { function, .. } => function.as_ref(),
            other => other,
        };
        if let Stmt::Function {
            name,
            name_span,
            function_id,
            params,
            return_type,
            ..
        } = function_stmt
        {
            if functions.contains_key(name) {
                return Err(Error::at_span(
                    ErrorKind::Name,
                    *name_span,
                    format!("function `{name}` is already defined"),
                ));
            }
            let id = FunctionId(resolved.functions.len());
            resolved.functions.insert(*function_id, id);
            functions.insert(
                name.clone(),
                Signature {
                    id,
                    params: params.iter().map(|(_, ty, _, _)| from_name(*ty)).collect(),
                    result: from_name(*return_type),
                    span: *name_span,
                },
            );
        }
    }
    let mut checker = Checker {
        scopes: vec![HashMap::new()],
        functions,
        return_type: None,
        loop_depth: 0,
        resolved,
        current_function: None,
    };
    for statement in statements {
        if !matches!(
            statement,
            Stmt::Function { .. } | Stmt::ExportFn { .. } | Stmt::Import { .. }
        ) {
            checker.statements(std::slice::from_ref(statement))?;
        }
    }
    for statement in statements {
        let function_stmt = match statement {
            Stmt::ExportFn { function, .. } => function.as_ref(),
            other => other,
        };
        if let Stmt::Function {
            name,
            function_id,
            params,
            return_type,
            body,
            ..
        } = function_stmt
        {
            checker.scopes = vec![HashMap::new()];
            checker.return_type = Some(from_name(*return_type));
            checker.current_function = checker.resolved.function_id(*function_id);
            checker.loop_depth = 0;
            for (param, ty, span, node_id) in params {
                if checker.scopes.last().unwrap().contains_key(param) {
                    return Err(Error::at_span(
                        ErrorKind::Name,
                        *span,
                        format!("parameter `{param}` is duplicated"),
                    ));
                }
                let binding_id = checker.add_binding(false);
                checker.resolved.declarations.insert(*node_id, binding_id);
                checker.scopes.last_mut().unwrap().insert(
                    param.clone(),
                    Binding {
                        id: binding_id,
                        ty: from_name(*ty),
                        mutable: false,
                    },
                );
            }
            let result = checker.statements(body);
            checker.scopes = vec![HashMap::new()];
            checker.return_type = None;
            checker.current_function = None;
            result?;
            if !always_returns(body) {
                let signature = checker.functions.get(name).unwrap();
                return Err(Error::at_span(
                    ErrorKind::Type,
                    signature.span,
                    format!("function `{name}` may finish without returning a value"),
                ));
            }
        }
    }
    Ok(checker.resolved)
}

struct Checker {
    scopes: Vec<HashMap<String, Binding>>,
    functions: HashMap<String, Signature>,
    return_type: Option<Type>,
    loop_depth: usize,
    resolved: ResolvedProgram,
    current_function: Option<FunctionId>,
}

impl Checker {
    fn add_binding(&mut self, mutable: bool) -> BindingId {
        let id = BindingId(self.resolved.bindings.len());
        self.resolved.bindings.push(BindingInfo {
            mutable,
            function: self.current_function,
        });
        id
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn statements(&mut self, statements: &[Stmt]) -> Result<(), Error> {
        for statement in statements {
            match statement {
                Stmt::Let(name, value, span, mutable, annotation, node_id) => {
                    let inferred = self.expression(value)?;
                    let ty = annotation.map(from_name).unwrap_or(inferred);
                    if ty != inferred {
                        return Err(Error::at_span(
                            ErrorKind::Type,
                            *span,
                            format!(
                                "initializer for `{name}` must be {}, found {}",
                                type_name(ty),
                                type_name(inferred)
                            ),
                        ));
                    }
                    if self.scopes.last().unwrap().contains_key(name) {
                        return Err(Error::at_span(
                            ErrorKind::Name,
                            *span,
                            format!("`{name}` is already defined in this scope"),
                        ));
                    }
                    let binding_id = self.add_binding(*mutable);
                    self.resolved.declarations.insert(*node_id, binding_id);
                    self.scopes.last_mut().unwrap().insert(
                        name.clone(),
                        Binding {
                            id: binding_id,
                            ty,
                            mutable: *mutable,
                        },
                    );
                }
                Stmt::Assign(name, value, span, node_id) => {
                    let Some(binding) = self.lookup(name) else {
                        return Err(Error::at_span(
                            ErrorKind::Name,
                            *span,
                            format!("unknown variable `{name}`"),
                        ));
                    };
                    if !binding.mutable {
                        return Err(Error::at_span(
                            ErrorKind::Type,
                            *span,
                            format!("cannot assign to immutable variable `{name}`"),
                        ));
                    }
                    self.resolved.references.insert(*node_id, binding.id);
                    let actual = self.expression(value)?;
                    self.require(actual, binding.ty, *span, "assignment")?;
                }
                Stmt::Print(expr, _) => {
                    self.expression(expr)?;
                }
                Stmt::While(condition, body, _) => {
                    let condition_type = self.expression(condition)?;
                    self.require(
                        condition_type,
                        Type::Bool,
                        expr_span(condition),
                        "while condition",
                    )?;
                    self.loop_depth += 1;
                    let result = self.block(body);
                    self.loop_depth -= 1;
                    result?;
                }
                Stmt::If(condition, then_body, else_body, _) => {
                    let condition_type = self.expression(condition)?;
                    self.require(
                        condition_type,
                        Type::Bool,
                        expr_span(condition),
                        "if condition",
                    )?;
                    self.block(then_body)?;
                    if let Some(body) = else_body {
                        self.block(body)?;
                    }
                }
                Stmt::Block(body) => self.block(body)?,
                Stmt::Break(position) | Stmt::Continue(position) if self.loop_depth == 0 => {
                    return Err(Error::at(
                        ErrorKind::Compile,
                        *position,
                        "loop control outside loop",
                    ));
                }
                Stmt::Break(_) | Stmt::Continue(_) => {}
                Stmt::Return(value, span) => {
                    let Some(expected) = self.return_type else {
                        return Err(Error::at_span(
                            ErrorKind::Compile,
                            *span,
                            "`return` outside function",
                        ));
                    };
                    let actual = self.expression(value)?;
                    self.require(actual, expected, *span, "return value")?;
                }
                Stmt::ExportFn { .. } => {}
                Stmt::Import { .. } => {}
                Stmt::Function { span, .. } => {
                    return Err(Error::at_span(
                        ErrorKind::Compile,
                        *span,
                        "nested function declarations are not supported",
                    ));
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, body: &[Stmt]) -> Result<(), Error> {
        self.scopes.push(HashMap::new());
        let result = self.statements(body);
        self.scopes.pop();
        result
    }

    fn require(
        &self,
        actual: Type,
        expected: Type,
        span: Span,
        context: &str,
    ) -> Result<(), Error> {
        if actual == expected {
            Ok(())
        } else {
            Err(Error::at_span(
                ErrorKind::Type,
                span,
                format!(
                    "{context} must be {}, found {}",
                    type_name(expected),
                    type_name(actual)
                ),
            ))
        }
    }

    fn expression(&mut self, expr: &Expr) -> Result<Type, Error> {
        match expr {
            Expr::Int(_, _) => Ok(Type::Int),
            Expr::Bool(_, _) => Ok(Type::Bool),
            Expr::Str(_, _) => Ok(Type::String),
            Expr::Var(name, span, node_id) => {
                let Some(binding) = self.lookup(name) else {
                    return Err(Error::at_span(
                        ErrorKind::Name,
                        *span,
                        format!("unknown variable `{name}`"),
                    ));
                };
                self.resolved.references.insert(*node_id, binding.id);
                Ok(binding.ty)
            }
            Expr::Call(name, args, span, node_id) => {
                let Some(signature) = self.functions.get(name) else {
                    return Err(Error::at_span(
                        ErrorKind::Name,
                        *span,
                        format!("unknown function `{name}`"),
                    ));
                };
                let function_id = signature.id;
                let result_type = signature.result;
                let expected_count = signature.params.len();
                self.resolved.calls.insert(*node_id, function_id);
                if args.len() != expected_count {
                    return Err(Error::at_span(
                        ErrorKind::Type,
                        *span,
                        format!(
                            "function `{name}` expects {expected_count} arguments, got {}",
                            args.len()
                        ),
                    ));
                }
                for (index, arg) in args.iter().enumerate() {
                    let actual = self.expression(arg)?;
                    let expected = self.functions.get(name).unwrap().params[index];
                    self.require(actual, expected, expr_span(arg), "function argument")?;
                }
                Ok(result_type)
            }
            Expr::UnaryMinus(inner, span) => {
                let actual = self.expression(inner)?;
                self.require(actual, Type::Int, *span, "unary `-` operand")?;
                Ok(Type::Int)
            }
            Expr::UnaryNot(inner, span) => {
                let actual = self.expression(inner)?;
                self.require(actual, Type::Bool, *span, "`!` operand")?;
                Ok(Type::Bool)
            }
            Expr::Binary(left, op, right, span) => {
                let lhs = self.expression(left)?;
                let rhs = self.expression(right)?;
                match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod => {
                        self.require(lhs, Type::Int, *span, "arithmetic operand")?;
                        self.require(rhs, Type::Int, *span, "arithmetic operand")?;
                        Ok(Type::Int)
                    }
                    Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                        self.require(lhs, Type::Int, *span, "comparison operand")?;
                        self.require(rhs, Type::Int, *span, "comparison operand")?;
                        Ok(Type::Bool)
                    }
                    Op::Eq | Op::Ne => {
                        if lhs == rhs {
                            Ok(Type::Bool)
                        } else {
                            Err(Error::at_span(
                                ErrorKind::Type,
                                *span,
                                format!(
                                    "equality operands must have the same type, found {} and {}",
                                    type_name(lhs),
                                    type_name(rhs)
                                ),
                            ))
                        }
                    }
                    Op::And | Op::Or => {
                        self.require(lhs, Type::Bool, *span, "logical operand")?;
                        self.require(rhs, Type::Bool, *span, "logical operand")?;
                        Ok(Type::Bool)
                    }
                }
            }
        }
    }
}

fn always_returns(statements: &[Stmt]) -> bool {
    for statement in statements {
        match statement {
            Stmt::Return(_, _) => return true,
            Stmt::Block(body) if always_returns(body) => return true,
            Stmt::If(_, then_body, Some(else_body), _)
                if always_returns(then_body) && always_returns(else_body) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn from_name(name: TypeName) -> Type {
    match name {
        TypeName::Int => Type::Int,
        TypeName::Bool => Type::Bool,
        TypeName::String => Type::String,
    }
}
fn type_name(ty: Type) -> &'static str {
    match ty {
        Type::Int => "Int",
        Type::Bool => "Bool",
        Type::String => "String",
    }
}
fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Int(_, span)
        | Expr::Bool(_, span)
        | Expr::Str(_, span)
        | Expr::Var(_, span, _)
        | Expr::Call(_, _, span, _)
        | Expr::UnaryMinus(_, span)
        | Expr::UnaryNot(_, span)
        | Expr::Binary(_, _, _, span) => *span,
    }
}
