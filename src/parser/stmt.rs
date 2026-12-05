use super::{
    BindingName, Expr, ImplItem, ImportName, MatchArm, MatchPattern, MutationSegment, Parser,
    RecordDecl, Stmt, TraitMethodSig, TypeName, span_of,
};
use crate::{
    Error,
    lexer::{Kind, Token},
};

impl Parser {
    pub(super) fn statement(&mut self) -> Result<Stmt, Error> {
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
            Kind::Ident(ref keyword) if keyword == "type" => self.record_decl(),
            Kind::Fn
                if matches!(
                    self.tokens.get(self.at + 1).map(|token| &token.kind),
                    Some(Kind::LeftParen)
                ) =>
            {
                self.expression_statement(token)
            }
            Kind::Fn => self.function(),
            Kind::Trait => self.trait_decl(),
            Kind::Impl => self.impl_decl(),
            Kind::Return => {
                self.bump();
                Ok(Stmt::Return(self.expression()?, span_of(&token)))
            }
            Kind::For => {
                self.bump();
                let binding = self.binding_name(false)?;
                if !matches!(self.current().kind, Kind::Ident(ref name) if name == "in") {
                    return self.error("expected `in` after for binding");
                }
                self.bump();
                let node_id = self.node_id();
                // Two slots hold the loop across iterations: the bound and the
                // cursor. Both shapes use the same two, so the count is fixed.
                let temp_ids: Vec<_> = (0..2).map(|_| self.node_id()).collect();
                let iterable = self.expression()?;
                if !self.eat(&Kind::LeftBrace) {
                    return self.error("expected `{` after for iterable");
                }
                let body = self.block()?;
                Ok(Stmt::For {
                    binding,
                    iterable,
                    body,
                    span: span_of(&token),
                    node_id,
                    temp_ids,
                })
            }
            Kind::Let | Kind::Var => {
                let mutable = matches!(self.bump().kind, Kind::Var);
                let declaration_span = span_of(&token);
                let name = self.binding_name(!mutable)?;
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
            Kind::Match => self.match_statement(),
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
            Kind::Ident(ref name) => {
                if name == "drop"
                    && matches!(
                        self.tokens.get(self.at + 1).map(|token| &token.kind),
                        Some(Kind::LeftParen)
                    )
                {
                    self.drop_statement(token)
                } else {
                    self.identifier_or_expression_statement(name.clone(), token)
                }
            }
            _ => self.expression_statement(token),
        }
    }

    fn expression_statement(&mut self, first: Token) -> Result<Stmt, Error> {
        let expression = self.expression()?;
        let span = crate::Span {
            start: first.start,
            end: self.tokens[self.at - 1].end,
            position: first.position,
        };
        Ok(Stmt::Expr(expression, span))
    }

    fn identifier_or_expression_statement(
        &mut self,
        root: String,
        first: Token,
    ) -> Result<Stmt, Error> {
        let checkpoint = (self.at, self.next_node_id);
        match self.expression() {
            Ok(expression) if !matches!(self.current().kind, Kind::Equal) => {
                let span = crate::Span {
                    start: first.start,
                    end: self.tokens[self.at - 1].end,
                    position: first.position,
                };
                return Ok(Stmt::Expr(expression, span));
            }
            _ => {
                self.at = checkpoint.0;
                self.next_node_id = checkpoint.1;
            }
        }
        self.identifier_statement(root, first)
    }

    fn drop_statement(&mut self, first: Token) -> Result<Stmt, Error> {
        self.bump();
        if !self.eat(&Kind::LeftParen) {
            return self.error("expected `(` after `drop`");
        }
        let name_token = self.bump();
        let name = match name_token.kind {
            Kind::Ident(name) => name,
            _ => return self.error("drop expects a simple local name"),
        };
        if !self.eat(&Kind::RightParen) {
            return self.error("expected `)` after dropped local name");
        }
        let node_id = self.node_id();
        Ok(Stmt::Drop {
            name,
            span: crate::Span {
                start: first.start,
                end: self.tokens[self.at - 1].end,
                position: first.position,
            },
            node_id,
        })
    }

    fn match_statement(&mut self) -> Result<Stmt, Error> {
        let start = self.bump();
        let value = self.expression()?;
        if !self.eat(&Kind::LeftBrace) {
            return self.error("expected `{` after match value");
        }
        self.separators();
        let mut arms = Vec::new();
        while !matches!(self.current().kind, Kind::RightBrace | Kind::Eof) {
            let pattern_token = self.bump();
            let pattern_span = span_of(&pattern_token);
            let pattern = match pattern_token.kind {
                Kind::Ident(name) if name == "Ok" => {
                    if !self.eat(&Kind::LeftParen) {
                        return self.error("expected `(` after match pattern");
                    }
                    let name_token = self.bump();
                    let name = match name_token.kind.clone() {
                        Kind::Ident(name) => name,
                        _ => return self.error("expected payload binding name"),
                    };
                    let node_id = self.node_id();
                    if !self.eat(&Kind::RightParen) {
                        return self.error("expected `)` after payload binding");
                    }
                    MatchPattern::Ok {
                        name,
                        span: span_of(&name_token),
                        node_id,
                    }
                }
                Kind::Ident(name) if name == "Err" => {
                    if !self.eat(&Kind::LeftParen) {
                        return self.error("expected `(` after match pattern");
                    }
                    let name_token = self.bump();
                    let name = match name_token.kind.clone() {
                        Kind::Ident(name) => name,
                        _ => return self.error("expected payload binding name"),
                    };
                    let node_id = self.node_id();
                    if !self.eat(&Kind::RightParen) {
                        return self.error("expected `)` after payload binding");
                    }
                    MatchPattern::Err {
                        name,
                        span: span_of(&name_token),
                        node_id,
                    }
                }
                Kind::Ident(name) if name == "Some" => {
                    if !self.eat(&Kind::LeftParen) {
                        return self.error("expected `(` after Some match pattern");
                    }
                    let name_token = self.bump();
                    let name = match name_token.kind.clone() {
                        Kind::Ident(name) => name,
                        _ => return self.error("expected payload binding name"),
                    };
                    let node_id = self.node_id();
                    if !self.eat(&Kind::RightParen) {
                        return self.error("expected `)` after payload binding");
                    }
                    MatchPattern::Some {
                        name,
                        span: span_of(&name_token),
                        node_id,
                    }
                }
                Kind::Ident(name) if name == "None" => MatchPattern::None { span: pattern_span },
                _ => return self.error("expected `Ok`, `Err`, `Some`, or `None` match pattern"),
            };
            self.separators();
            if !self.eat(&Kind::LeftBrace) {
                return self.error("expected `{` after match pattern");
            }
            let body = self.block()?;
            let span = crate::Span {
                start: pattern_token.start,
                end: self.tokens[self.at - 1].end,
                position: pattern_token.position,
            };
            arms.push(MatchArm {
                pattern,
                body,
                span,
            });
            self.separators();
            if self.eat(&Kind::Comma) {
                self.separators();
            }
            if matches!(self.current().kind, Kind::RightBrace | Kind::Eof) {
                break;
            }
        }
        if !self.eat(&Kind::RightBrace) {
            return self.error("expected `}` to close match");
        }
        Ok(Stmt::Match {
            value,
            arms,
            span: crate::Span {
                start: start.start,
                end: self.tokens[self.at - 1].end,
                position: start.position,
            },
        })
    }

    fn identifier_statement(&mut self, root: String, first: Token) -> Result<Stmt, Error> {
        self.bump();
        let root_span = span_of(&first);
        let mut path = Vec::new();
        loop {
            if self.eat(&Kind::Dot) {
                let tok = self.bump();
                let name = match tok.kind.clone() {
                    Kind::Ident(s) => s,
                    _ => return self.error("expected field name"),
                };
                path.push(MutationSegment::Field {
                    name,
                    span: span_of(&tok),
                });
            } else if self.eat(&Kind::LeftBracket) {
                let start = self.tokens[self.at - 1].clone();
                let expr = self.expression()?;
                if !self.eat(&Kind::RightBracket) {
                    return self.error("expected `]`");
                }
                let end = self.tokens[self.at - 1].clone();
                path.push(MutationSegment::Index {
                    expr,
                    span: crate::Span {
                        start: start.start,
                        end: end.end,
                        position: start.position,
                    },
                });
            } else {
                break;
            }
        }
        if !self.eat(&Kind::Equal) {
            return self.error("expected `=` in assignment");
        }
        let node_id = self.node_id();
        let value = self.expression()?;
        let span = crate::Span {
            start: first.start,
            end: self.tokens[self.at - 1].end,
            position: first.position,
        };
        if path.is_empty() {
            Ok(Stmt::Assign(root, value, span, node_id))
        } else {
            Ok(Stmt::Mutate {
                root,
                root_span,
                path,
                value,
                span,
                node_id,
            })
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

    fn binding_name(&mut self, allow_own: bool) -> Result<BindingName, Error> {
        let token = self.current().clone();
        if matches!(token.kind, Kind::Ident(ref name) if name == "own")
            && matches!(
                self.tokens.get(self.at + 1).map(|token| &token.kind),
                Some(Kind::Ident(_))
            )
        {
            if !allow_own {
                return Err(Error::at_span(
                    crate::ErrorKind::Syntax,
                    span_of(&token),
                    "`own` cannot be used with `var`",
                ));
            }
            self.bump();
            let name = self.bump();
            let Kind::Ident(name) = name.kind else {
                unreachable!("checked binding name token");
            };
            if name == "own" {
                return Err(Error::at_span(
                    crate::ErrorKind::Syntax,
                    span_of(&self.tokens[self.at - 1]),
                    "`own` modifiers cannot be nested",
                ));
            }
            return Ok(BindingName {
                name,
                own: Some(span_of(&token)),
            });
        }
        match self.bump().kind {
            Kind::Ident(name) => Ok(BindingName { name, own: None }),
            _ => self.error("expected variable name"),
        }
    }

    pub(super) fn closure(&mut self) -> Result<Expr, Error> {
        if !self.eat(&Kind::LeftParen) {
            return self.error("expected `(` after anonymous fn");
        }
        let mut params = Vec::new();
        if !matches!(self.current().kind, Kind::RightParen) {
            loop {
                let parameter_token = self.current().clone();
                if matches!(parameter_token.kind, Kind::Ident(ref name) if name == "own")
                    && matches!(
                        self.tokens.get(self.at + 1).map(|token| &token.kind),
                        Some(Kind::Ident(_))
                    )
                {
                    return Err(Error::at_span(
                        crate::ErrorKind::Syntax,
                        span_of(&parameter_token),
                        "closure parameters cannot be own",
                    ));
                }
                let parameter = self.binding_name(false)?;
                let parameter_span = match self.tokens.get(self.at.saturating_sub(1)) {
                    Some(token) => span_of(token),
                    None => unreachable!("parameter name token exists"),
                };
                if !self.eat(&Kind::Colon) {
                    return self.error("expected `:` after closure parameter name");
                }
                let ty = self.type_name()?;
                let node_id = self.node_id();
                params.push((parameter, ty, parameter_span, node_id));
                if !self.eat(&Kind::Comma) {
                    break;
                }
            }
        }
        if !self.eat(&Kind::RightParen) {
            return self.error("expected `)` after closure parameters");
        }
        if !self.eat(&Kind::Arrow) {
            return self.error("expected `->` and return type after closure parameters");
        }
        if matches!(self.current().kind, Kind::Ident(ref name) if name == "own") {
            let token = self.bump();
            return Err(Error::at_span(
                crate::ErrorKind::Syntax,
                span_of(&token),
                "closure return types cannot be own",
            ));
        }
        let return_type = self.type_name()?;
        let node_id = self.node_id();
        if !self.eat(&Kind::LeftBrace) {
            return self.error("expected `{` before closure body");
        }
        let body = self.block()?;
        Ok(Expr::Closure {
            params,
            return_type,
            body,
            node_id,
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
                let parameter = self.binding_name(true)?;
                let parameter_span = match self.tokens.get(self.at.saturating_sub(1)) {
                    Some(token) => span_of(token),
                    None => unreachable!("parameter name token exists"),
                };
                if !self.eat(&Kind::Colon) {
                    return self.error("expected `:` after parameter name");
                }
                let ty = self.type_name()?;
                let node_id = self.node_id();
                params.push((parameter, ty, parameter_span, node_id));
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
        let return_own = if matches!(self.current().kind, Kind::Ident(ref name) if name == "own") {
            let token = self.bump();
            Some(span_of(&token))
        } else {
            None
        };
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
            return_own,
            body,
            span: crate::Span {
                start: start.start,
                end: end.end,
                position: start.position,
            },
        })
    }

    fn trait_decl(&mut self) -> Result<Stmt, Error> {
        let start = self.bump();
        let name_token = self.bump();
        let (name, name_span) = match name_token.kind.clone() {
            Kind::Ident(n) => (n, span_of(&name_token)),
            _ => return self.error("expected trait name"),
        };
        if !self.eat(&Kind::LeftBrace) {
            return self.error("expected `{` after trait name");
        }
        let mut methods = Vec::new();
        self.separators();
        while !matches!(self.current().kind, Kind::RightBrace | Kind::Eof) {
            if !self.eat(&Kind::Fn) {
                return self.error("expected `fn` in trait method list");
            }
            let method_token = self.bump();
            let method_span = span_of(&method_token);
            let method = match method_token.kind.clone() {
                Kind::Ident(n) => (n, method_span),
                _ => return self.error("expected trait method name"),
            };
            if !self.eat(&Kind::LeftParen) {
                return self.error("expected `(` after trait method name");
            }
            let mut params = Vec::new();
            if !matches!(self.current().kind, Kind::RightParen) {
                loop {
                    self.binding_name(true)?;
                    if !self.eat(&Kind::Colon) {
                        return self.error("expected `:` after parameter name");
                    }
                    params.push(self.type_name()?);
                    if !self.eat(&Kind::Comma) {
                        break;
                    }
                }
            }
            if !self.eat(&Kind::RightParen) {
                return self.error("expected `)` after trait method parameters");
            }
            if !self.eat(&Kind::Arrow) {
                return self.error("expected `->` after trait method parameters");
            }
            let result = self.type_name()?;
            methods.push(TraitMethodSig {
                name: method.0,
                name_span: method.1,
                params,
                result,
            });
            self.separators();
        }
        if !self.eat(&Kind::RightBrace) {
            return self.error("expected `}` after trait methods");
        }
        let end = &self.tokens[self.at - 1];
        Ok(Stmt::Trait {
            name,
            name_span,
            methods,
            span: crate::Span {
                start: start.start,
                end: end.end,
                position: start.position,
            },
        })
    }

    fn impl_decl(&mut self) -> Result<Stmt, Error> {
        let start = self.bump();
        let trait_token = self.bump();
        let (trait_name, trait_span) = match trait_token.kind.clone() {
            Kind::Ident(n) => (n, span_of(&trait_token)),
            _ => return self.error("expected trait name after `impl`"),
        };
        if !matches!(self.current().kind, Kind::For) {
            return self.error("expected `for` after impl trait name");
        }
        self.bump();
        let type_token = self.bump();
        let type_span = span_of(&type_token);
        let type_name = match type_token.kind.clone() {
            Kind::Ident(n) => TypeName::Named(n),
            Kind::LeftBracket => self.impl_array_type()?,
            Kind::Number(_) => TypeName::Int,
            Kind::True => TypeName::Bool,
            Kind::False => TypeName::Bool,
            Kind::String(_) => TypeName::String,
            _ => return self.error("expected type name after `for`"),
        };
        if !self.eat(&Kind::LeftBrace) {
            return self.error("expected `{` after impl type name");
        }
        let mut items = Vec::new();
        self.separators();
        while !matches!(self.current().kind, Kind::RightBrace | Kind::Eof) {
            let item_token = self.bump();
            let item_start = item_token.start;
            match item_token.kind.clone() {
                Kind::Fn => {
                    let function = self.function()?;
                    let Stmt::Function {
                        name,
                        name_span,
                        function_id,
                        params,
                        return_type,
                        return_own,
                        body,
                        span,
                    } = function
                    else {
                        unreachable!("function parses into Stmt::Function");
                    };
                    let _ = return_own;
                    items.push(ImplItem::Method {
                        name,
                        name_span,
                        function_id,
                        params,
                        return_type,
                        body,
                        span,
                    });
                }
                _ => {
                    // Only `type` items remain, and that is already a keyword.
                    let item = match item_token.kind {
                        Kind::Ident(ref word) if word == "type" => {
                            let name_token = self.bump();
                            let (name, name_span) = match name_token.kind.clone() {
                                Kind::Ident(n) => (n, span_of(&name_token)),
                                _ => {
                                    return self.error("expected associated type name");
                                }
                            };
                            if !self.eat(&Kind::Equal) {
                                return self.error("expected `=` in associated type binding");
                            }
                            let ty = self.type_name()?;
                            let span = crate::Span {
                                start: item_start,
                                end: self.tokens[self.at - 1].end,
                                position: item_token.position,
                            };
                            ImplItem::AssociatedType {
                                name,
                                name_span,
                                ty,
                                span,
                            }
                        }
                        _ => return self.error("expected `fn` or `type` in impl block"),
                    };
                    items.push(item);
                }
            }
            self.separators();
        }
        if !self.eat(&Kind::RightBrace) {
            return self.error("expected `}` after impl block");
        }
        let end = &self.tokens[self.at - 1];
        Ok(Stmt::Impl {
            trait_name,
            trait_span,
            type_name,
            type_span,
            items,
            span: crate::Span {
                start: start.start,
                end: end.end,
                position: start.position,
            },
        })
    }

    fn impl_array_type(&mut self) -> Result<TypeName, Error> {
        // The `[` was consumed by the caller; annotations only spell array types
        // as `[T]`, so this mirrors how `type_name` reads them.
        let element = self.type_name()?;
        if !self.eat(&Kind::RightBracket) {
            return self.error("expected `]` after impl array element type");
        }
        Ok(TypeName::Array(Box::new(element)))
    }

    fn record_decl(&mut self) -> Result<Stmt, Error> {
        let start = self.bump();
        let name_token = self.bump();
        let (name, name_span) = match name_token.kind.clone() {
            Kind::Ident(n) => (n, span_of(&name_token)),
            _ => return self.error("expected type name"),
        };
        if !self.eat(&Kind::Equal) || !self.eat(&Kind::LeftBrace) {
            return self.error("expected `= {` in record declaration");
        }
        let mut fields = Vec::new();
        while !matches!(self.current().kind, Kind::RightBrace | Kind::Eof) {
            let tok = self.bump();
            let field = match tok.kind.clone() {
                Kind::Ident(n) => n,
                _ => return self.error("expected record field name"),
            };
            if !self.eat(&Kind::Colon) {
                return self.error("expected `:` after field name");
            }
            fields.push((field, span_of(&tok), self.type_name()?));
            if !self.eat(&Kind::Comma) {
                break;
            }
        }
        if !self.eat(&Kind::RightBrace) {
            return self.error("expected `}` after record fields");
        }
        let end = &self.tokens[self.at - 1];
        Ok(Stmt::TypeDecl(RecordDecl {
            name,
            name_span,
            fields,
            span: crate::Span {
                start: start.start,
                end: end.end,
                position: start.position,
            },
        }))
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
}
