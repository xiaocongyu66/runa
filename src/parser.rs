use crate::{
    Error, Position,
    lexer::{Kind, Token},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(pub usize);

#[derive(Clone, Debug)]
pub enum Expr {
    Int(i128, crate::Span),
    Bool(bool, crate::Span),
    Str(String, crate::Span),
    Var(String, crate::Span, NodeId),
    UnaryMinus(Box<Expr>, crate::Span),
    UnaryNot(Box<Expr>, crate::Span),
    Binary(Box<Expr>, Op, Box<Expr>, crate::Span),
    Call(String, Vec<Expr>, crate::Span, NodeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeName {
    Int,
    Bool,
    String,
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub struct ImportName {
    pub imported: String,
    pub imported_span: crate::Span,
    pub local: String,
    pub local_span: crate::Span,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Import {
        path: String,
        path_span: crate::Span,
        names: Vec<ImportName>,
        span: crate::Span,
    },
    ExportFn {
        function: Box<Stmt>,
        span: crate::Span,
    },
    Let(String, Expr, crate::Span, bool, Option<TypeName>, NodeId),
    Assign(String, Expr, crate::Span, NodeId),
    Print(Expr, crate::Span),
    While(Expr, Vec<Stmt>, crate::Span),
    If(Expr, Vec<Stmt>, Option<Vec<Stmt>>, crate::Span),
    Break(Position),
    Continue(Position),
    Block(Vec<Stmt>),
    Function {
        name: String,
        name_span: crate::Span,
        function_id: NodeId,
        params: Vec<(String, TypeName, crate::Span, NodeId)>,
        return_type: TypeName,
        body: Vec<Stmt>,
        span: crate::Span,
    },
    Return(Expr, crate::Span),
}

pub fn parse(tokens: Vec<Token>) -> Result<Vec<Stmt>, Error> {
    Parser {
        tokens,
        at: 0,
        next_node_id: 0,
    }
    .program()
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    next_node_id: usize,
}

impl Parser {
    fn node_id(&mut self) -> NodeId {
        let id = NodeId(self.next_node_id);
        self.next_node_id += 1;
        id
    }

    fn current(&self) -> &Token {
        &self.tokens[self.at]
    }

    fn bump(&mut self) -> Token {
        let token = self.tokens[self.at].clone();
        self.at += 1;
        token
    }

    fn eat(&mut self, kind: &Kind) -> bool {
        if std::mem::discriminant(&self.current().kind) == std::mem::discriminant(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn error<T>(&self, message: &str) -> Result<T, Error> {
        let token = self.current();
        Err(Error::at_span(
            crate::ErrorKind::Syntax,
            crate::Span {
                start: token.start,
                end: token.end,
                position: token.position,
            },
            message,
        ))
    }

    fn separators(&mut self) {
        while matches!(self.current().kind, Kind::Newline | Kind::Semicolon) {
            self.bump();
        }
    }

    fn program(mut self) -> Result<Vec<Stmt>, Error> {
        let mut body = Vec::new();
        self.separators();
        while !matches!(self.current().kind, Kind::Eof) {
            body.push(self.statement()?);
            if !matches!(self.current().kind, Kind::RightBrace | Kind::Eof)
                && !matches!(self.current().kind, Kind::Newline | Kind::Semicolon)
            {
                return self.error("expected a newline or `;` after statement");
            }
            self.separators();
        }
        Ok(body)
    }

    fn statement(&mut self) -> Result<Stmt, Error> {
        let token = self.current().clone();
        match token.kind.clone() {
            Kind::Import => self.import(),
            Kind::Export => {
                self.bump();
                if !matches!(self.current().kind, Kind::Fn) {
                    return self.error("expected `fn` after `export`");
                }
                let function = self.function()?;
                let end = match &function {
                    Stmt::Function { span, .. } => span.end,
                    _ => unreachable!(),
                };
                Ok(Stmt::ExportFn {
                    function: Box::new(function),
                    span: crate::Span {
                        start: token.start,
                        end,
                        position: token.position,
                    },
                })
            }
            Kind::Fn => self.function(),
            Kind::Return => {
                self.bump();
                Ok(Stmt::Return(self.expression()?, span_of(&token)))
            }
            Kind::Let | Kind::Var => {
                let mutable = matches!(self.bump().kind, Kind::Var);
                let declaration_span = span_of(&token);
                let name = match self.bump().kind {
                    Kind::Ident(name) => name,
                    _ => return self.error("expected variable name after `let`"),
                };
                let annotation = if self.eat(&Kind::Colon) {
                    Some(self.type_name()?)
                } else {
                    None
                };
                if !self.eat(&Kind::Equal) {
                    return self.error("expected `=` after variable declaration");
                }
                let node_id = self.node_id();
                Ok(Stmt::Let(
                    name,
                    self.expression()?,
                    declaration_span,
                    mutable,
                    annotation,
                    node_id,
                ))
            }
            Kind::Print => {
                self.bump();
                if !self.eat(&Kind::LeftParen) {
                    return self.error("expected `(` after `print`");
                }
                let expression = self.expression()?;
                if !self.eat(&Kind::RightParen) {
                    return self.error("expected `)` after print value");
                }
                Ok(Stmt::Print(expression, span_of(&token)))
            }
            Kind::While => {
                self.bump();
                let condition = self.expression()?;
                if !self.eat(&Kind::LeftBrace) {
                    return self.error("expected `{` after while condition");
                }
                let body = self.block()?;
                Ok(Stmt::While(condition, body, span_of(&token)))
            }
            Kind::If => {
                self.bump();
                let condition = self.expression()?;
                if !self.eat(&Kind::LeftBrace) {
                    return self.error("expected `{` after if condition");
                }
                let then_branch = self.block()?;
                let checkpoint = self.at;
                self.separators();
                let else_branch = if self.eat(&Kind::Else) {
                    self.separators();
                    if self.eat(&Kind::If) {
                        self.at -= 1;
                        Some(vec![self.statement()?])
                    } else if self.eat(&Kind::LeftBrace) {
                        Some(self.block()?)
                    } else {
                        return self.error("expected `if` or `{` after `else`");
                    }
                } else {
                    self.at = checkpoint;
                    None
                };
                Ok(Stmt::If(
                    condition,
                    then_branch,
                    else_branch,
                    span_of(&token),
                ))
            }
            Kind::Break => {
                self.bump();
                Ok(Stmt::Break(token.position))
            }
            Kind::Continue => {
                self.bump();
                Ok(Stmt::Continue(token.position))
            }
            Kind::LeftBrace => {
                self.bump();
                Ok(Stmt::Block(self.block()?))
            }
            Kind::Ident(ref name)
                if matches!(
                    self.tokens.get(self.at + 1).map(|token| &token.kind),
                    Some(Kind::Equal)
                ) =>
            {
                self.bump();
                self.bump();
                let node_id = self.node_id();
                Ok(Stmt::Assign(
                    name.clone(),
                    self.expression()?,
                    span_of(&token),
                    node_id,
                ))
            }
            _ => self.error("expected `let`, assignment, `print`, `while`, or block"),
        }
    }

    fn import(&mut self) -> Result<Stmt, Error> {
        let start = self.bump();
        if !self.eat(&Kind::LeftBrace) {
            return self.error("expected `{` after `import`");
        }
        let mut names = Vec::new();
        if !matches!(self.current().kind, Kind::RightBrace) {
            loop {
                let imported_token = self.bump();
                let imported = match imported_token.kind.clone() {
                    Kind::Ident(name) => name,
                    _ => return self.error("expected imported function name"),
                };
                let imported_span = span_of(&imported_token);
                let (local, local_span) = if self.eat(&Kind::As) {
                    let alias = self.bump();
                    match alias.kind.clone() {
                        Kind::Ident(name) => (name, span_of(&alias)),
                        _ => return self.error("expected local name after `as`"),
                    }
                } else {
                    (imported.clone(), imported_span)
                };
                names.push(ImportName {
                    imported,
                    imported_span,
                    local,
                    local_span,
                });
                if !self.eat(&Kind::Comma) {
                    break;
                }
            }
        }
        if !self.eat(&Kind::RightBrace) {
            return self.error("expected `}` after imports");
        }
        if !self.eat(&Kind::From) {
            return self.error("expected `from` after imports");
        }
        let path_token = self.bump();
        let path = match &path_token.kind {
            Kind::String(path) => path.clone(),
            _ => return self.error("expected module path string after `from`"),
        };
        let path_span = span_of(&path_token);
        Ok(Stmt::Import {
            path,
            path_span,
            names,
            span: crate::Span {
                start: start.start,
                end: path_token.end,
                position: start.position,
            },
        })
    }

    fn function(&mut self) -> Result<Stmt, Error> {
        let start = self.bump();
        let name_token = self.bump();
        let function_id = self.node_id();
        let (name, name_span) = match name_token.kind.clone() {
            Kind::Ident(name) => (name, span_of(&name_token)),
            _ => return self.error("expected function name after `fn`"),
        };
        if !self.eat(&Kind::LeftParen) {
            return self.error("expected `(` after function name");
        }
        let mut params = Vec::new();
        if !matches!(self.current().kind, Kind::RightParen) {
            loop {
                let parameter = self.bump();
                let (parameter_name, parameter_span) = match parameter.kind.clone() {
                    Kind::Ident(name) => (name, span_of(&parameter)),
                    _ => return self.error("expected parameter name"),
                };
                if !self.eat(&Kind::Colon) {
                    return self.error("expected `:` after parameter name");
                }
                let ty = self.type_name()?;
                let node_id = self.node_id();
                params.push((parameter_name, ty, parameter_span, node_id));
                if !self.eat(&Kind::Comma) {
                    break;
                }
            }
        }
        if !self.eat(&Kind::RightParen) {
            return self.error("expected `)` after parameters");
        }
        if !self.eat(&Kind::Arrow) {
            return self.error("expected `->` and return type after parameters");
        }
        let return_type = self.type_name()?;
        if !self.eat(&Kind::LeftBrace) {
            return self.error("expected `{` before function body");
        }
        let body = self.block()?;
        let end = &self.tokens[self.at - 1];
        Ok(Stmt::Function {
            name,
            name_span,
            function_id,
            params,
            return_type,
            body,
            span: crate::Span {
                start: start.start,
                end: end.end,
                position: start.position,
            },
        })
    }

    fn type_name(&mut self) -> Result<TypeName, Error> {
        let token = self.bump();
        match token.kind {
            Kind::Ident(name) if name == "Int" => Ok(TypeName::Int),
            Kind::Ident(name) if name == "Bool" => Ok(TypeName::Bool),
            Kind::Ident(name) if name == "String" => Ok(TypeName::String),
            _ => self.error("expected type `Int`, `Bool`, or `String`"),
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>, Error> {
        let mut body = Vec::new();
        self.separators();
        while !matches!(self.current().kind, Kind::RightBrace | Kind::Eof) {
            body.push(self.statement()?);
            if !matches!(self.current().kind, Kind::RightBrace)
                && !matches!(self.current().kind, Kind::Newline | Kind::Semicolon)
            {
                return self.error("expected a newline or `;` after statement");
            }
            self.separators();
        }
        if !self.eat(&Kind::RightBrace) {
            return self.error("expected `}` to close block");
        }
        Ok(body)
    }

    fn expression(&mut self) -> Result<Expr, Error> {
        self.or()
    }

    fn or(&mut self) -> Result<Expr, Error> {
        let mut expression = self.and()?;
        while self.eat(&Kind::OrOr) {
            let span = span_of(&self.tokens[self.at - 1]);
            expression = Expr::Binary(Box::new(expression), Op::Or, Box::new(self.and()?), span);
        }
        Ok(expression)
    }

    fn and(&mut self) -> Result<Expr, Error> {
        let mut expression = self.equality()?;
        while self.eat(&Kind::AndAnd) {
            let span = span_of(&self.tokens[self.at - 1]);
            expression = Expr::Binary(
                Box::new(expression),
                Op::And,
                Box::new(self.equality()?),
                span,
            );
        }
        Ok(expression)
    }

    fn equality(&mut self) -> Result<Expr, Error> {
        let mut expression = self.comparison()?;
        loop {
            let op = if self.eat(&Kind::EqualEqual) {
                Op::Eq
            } else if self.eat(&Kind::BangEqual) {
                Op::Ne
            } else {
                break;
            };
            let span = span_of(&self.tokens[self.at - 1]);
            expression = Expr::Binary(Box::new(expression), op, Box::new(self.comparison()?), span);
        }
        Ok(expression)
    }

    fn comparison(&mut self) -> Result<Expr, Error> {
        let mut expression = self.term()?;
        loop {
            let op = match self.current().kind {
                Kind::Less => Op::Lt,
                Kind::LessEqual => Op::Le,
                Kind::Greater => Op::Gt,
                Kind::GreaterEqual => Op::Ge,
                _ => break,
            };
            self.bump();
            let span = span_of(&self.tokens[self.at - 1]);
            expression = Expr::Binary(Box::new(expression), op, Box::new(self.term()?), span);
        }
        Ok(expression)
    }

    fn term(&mut self) -> Result<Expr, Error> {
        let mut expression = self.factor()?;
        loop {
            let op = match self.current().kind {
                Kind::Plus => Op::Add,
                Kind::Minus => Op::Sub,
                _ => break,
            };
            self.bump();
            let span = span_of(&self.tokens[self.at - 1]);
            expression = Expr::Binary(Box::new(expression), op, Box::new(self.factor()?), span);
        }
        Ok(expression)
    }

    fn factor(&mut self) -> Result<Expr, Error> {
        let mut expression = self.unary()?;
        loop {
            let op = match self.current().kind {
                Kind::Star => Op::Mul,
                Kind::Slash => Op::Div,
                Kind::Percent => Op::Mod,
                _ => break,
            };
            self.bump();
            let span = span_of(&self.tokens[self.at - 1]);
            expression = Expr::Binary(Box::new(expression), op, Box::new(self.unary()?), span);
        }
        Ok(expression)
    }

    fn unary(&mut self) -> Result<Expr, Error> {
        if self.eat(&Kind::Bang) {
            let span = span_of(&self.tokens[self.at - 1]);
            return Ok(Expr::UnaryNot(Box::new(self.unary()?), span));
        }
        if self.eat(&Kind::Minus) {
            let span = span_of(&self.tokens[self.at - 1]);
            let operand = self.unary()?;
            return match operand {
                Expr::Int(value, value_span) => Ok(Expr::Int(-value, value_span)),
                other => Ok(Expr::UnaryMinus(Box::new(other), span)),
            };
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, Error> {
        let token = self.bump();
        match token.kind.clone() {
            Kind::Number(value) => Ok(Expr::Int(value, span_of(&token))),
            Kind::True => Ok(Expr::Bool(true, span_of(&token))),
            Kind::False => Ok(Expr::Bool(false, span_of(&token))),
            Kind::String(value) => Ok(Expr::Str(value, span_of(&token))),
            Kind::Ident(name) => {
                let name_span = span_of(&token);
                if self.eat(&Kind::LeftParen) {
                    let mut args = Vec::new();
                    if !matches!(self.current().kind, Kind::RightParen) {
                        loop {
                            args.push(self.expression()?);
                            if !self.eat(&Kind::Comma) {
                                break;
                            }
                        }
                    }
                    if !self.eat(&Kind::RightParen) {
                        return self.error("expected `)` after arguments");
                    }
                    let end = self.tokens[self.at - 1].end;
                    let node_id = self.node_id();
                    Ok(Expr::Call(
                        name,
                        args,
                        crate::Span {
                            start: name_span.start,
                            end,
                            position: name_span.position,
                        },
                        node_id,
                    ))
                } else {
                    let node_id = self.node_id();
                    Ok(Expr::Var(name, name_span, node_id))
                }
            }
            Kind::LeftParen => {
                let expression = self.expression()?;
                if !self.eat(&Kind::RightParen) {
                    return self.error("expected `)`");
                }
                Ok(expression)
            }
            _ => Err(Error::at_span(
                crate::ErrorKind::Syntax,
                span_of(&token),
                "expected expression",
            )),
        }
    }
}

fn span_of(token: &Token) -> crate::Span {
    crate::Span {
        start: token.start,
        end: token.end,
        position: token.position,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_source(source: &str) -> Result<Vec<Stmt>, Error> {
        super::parse(crate::lexer::scan(source)?)
    }

    #[test]
    fn parses_named_imports_and_exported_functions() {
        let statements = parse_source(
            "import { add, sub as minus } from \"./math.rua\"\nexport fn run(x: Int) -> Int { return add(x) }",
        )
        .unwrap();
        match &statements[0] {
            Stmt::Import { path, names, .. } => {
                assert_eq!(path, "./math.rua");
                assert_eq!(names.len(), 2);
                assert_eq!(names[0].imported, "add");
                assert_eq!(names[0].local, "add");
                assert_eq!(names[1].imported, "sub");
                assert_eq!(names[1].local, "minus");
            }
            _ => panic!("expected import statement"),
        }
        assert!(matches!(statements[1], Stmt::ExportFn { .. }));
    }

    #[test]
    fn import_syntax_errors_are_reported() {
        for source in [
            "import add from \"./math.rua\"",
            "import { add } \"./math.rua\"",
            "import { add } from 1",
            "export let value = 1",
        ] {
            assert_eq!(
                parse_source(source).unwrap_err().kind(),
                crate::ErrorKind::Syntax
            );
        }
    }
}
