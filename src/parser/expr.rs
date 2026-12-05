use super::{Expr, Op, Parser, span_of};
use crate::{Error, lexer::Kind};

impl Parser {
    pub(super) fn expression(&mut self) -> Result<Expr, Error> {
        // `..` is looser than every binary operator, which matches how it is
        // only ever consumed by `for`: the bounds are plain expressions and the
        // range itself never appears inside a larger expression.
        let mut expression = self.or()?;
        while self.eat(&Kind::DotDot) {
            let start = self.tokens[self.at - 1].clone();
            let end_expr = self.or()?;
            let span = crate::Span {
                start: start.start,
                end: self.tokens[self.at - 1].end,
                position: start.position,
            };
            let node_id = self.node_id();
            expression = Expr::Range(Box::new(expression), Box::new(end_expr), span, node_id);
        }
        Ok(expression)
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
        let mut base = match token.kind.clone() {
            Kind::Number(value) => Expr::Int(value, span_of(&token)),
            Kind::True => Expr::Bool(true, span_of(&token)),
            Kind::False => Expr::Bool(false, span_of(&token)),
            Kind::String(value) => Expr::Str(value, span_of(&token)),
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
                    Expr::Call(
                        name,
                        args,
                        crate::Span {
                            start: name_span.start,
                            end,
                            position: name_span.position,
                        },
                        node_id,
                    )
                } else if matches!(self.current().kind, Kind::LeftBrace)
                    && (matches!(
                        self.tokens.get(self.at + 1).map(|token| &token.kind),
                        Some(Kind::RightBrace)
                    ) || matches!(
                        self.tokens.get(self.at + 1).map(|token| &token.kind),
                        Some(Kind::Ident(_))
                    ) && matches!(
                        self.tokens.get(self.at + 2).map(|token| &token.kind),
                        Some(Kind::Colon)
                    ))
                {
                    self.bump();
                    let mut fields = Vec::new();
                    if !matches!(self.current().kind, Kind::RightBrace) {
                        loop {
                            let field = self.bump();
                            let field_name = match field.kind.clone() {
                                Kind::Ident(s) => s,
                                _ => return self.error("expected record field"),
                            };
                            if !self.eat(&Kind::Colon) {
                                return self.error("expected `:` after field name");
                            }
                            fields.push((field_name, span_of(&field), self.expression()?));
                            if !self.eat(&Kind::Comma) {
                                break;
                            }
                        }
                    }
                    if !self.eat(&Kind::RightBrace) {
                        return self.error("expected `}` after record literal");
                    }
                    let span = crate::Span {
                        start: token.start,
                        end: self.tokens[self.at - 1].end,
                        position: token.position,
                    };
                    let node_id = self.node_id();
                    Expr::Record {
                        name,
                        fields,
                        span,
                        node_id,
                    }
                } else {
                    let node_id = self.node_id();
                    Expr::Var(name, name_span, node_id)
                }
            }
            Kind::Fn => self.closure()?,
            Kind::LeftBracket => {
                let mut items = Vec::new();
                if !matches!(self.current().kind, Kind::RightBracket) {
                    loop {
                        items.push(self.expression()?);
                        if !self.eat(&Kind::Comma) {
                            break;
                        }
                    }
                }
                if !self.eat(&Kind::RightBracket) {
                    return self.error("expected `]`");
                }
                let span = crate::Span {
                    start: token.start,
                    end: self.tokens[self.at - 1].end,
                    position: token.position,
                };
                let id = self.node_id();
                Expr::Array(items, span, id)
            }
            Kind::LeftParen => {
                let expression = self.expression()?;
                if !self.eat(&Kind::RightParen) {
                    return self.error("expected `)`");
                }
                expression
            }
            _ => {
                return Err(Error::at_span(
                    crate::ErrorKind::Syntax,
                    span_of(&token),
                    "expected expression",
                ));
            }
        };
        loop {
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
                    return self.error("expected `)` after indirect call arguments");
                }
                let span = crate::Span {
                    start: token.start,
                    end: self.tokens[self.at - 1].end,
                    position: token.position,
                };
                let node_id = self.node_id();
                base = Expr::Invoke(Box::new(base), args, span, node_id);
            } else if self.eat(&Kind::Dot) {
                let field = self.bump();
                let name = match field.kind {
                    Kind::Ident(n) => n,
                    _ => return self.error("expected field name"),
                };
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
                        return self.error("expected `)` after method arguments");
                    }
                    let span = crate::Span {
                        start: token.start,
                        end: self.tokens[self.at - 1].end,
                        position: token.position,
                    };
                    let node_id = self.node_id();
                    base = Expr::MethodCall {
                        receiver: Box::new(base),
                        method: name,
                        args,
                        span,
                        node_id,
                    };
                } else {
                    let span = crate::Span {
                        start: token.start,
                        end: field.end,
                        position: token.position,
                    };
                    let id = self.node_id();
                    base = Expr::Field(Box::new(base), name, span, id);
                }
            } else if self.eat(&Kind::LeftBracket) {
                let index = self.expression()?;
                if !self.eat(&Kind::RightBracket) {
                    return self.error("expected `]`");
                }
                let span = crate::Span {
                    start: token.start,
                    end: self.tokens[self.at - 1].end,
                    position: token.position,
                };
                let id = self.node_id();
                base = Expr::Index(Box::new(base), Box::new(index), span, id);
            } else if self.eat(&Kind::Question) {
                let question = &self.tokens[self.at - 1];
                let span = crate::Span {
                    start: token.start,
                    end: question.end,
                    position: token.position,
                };
                let id = self.node_id();
                base = Expr::Try(Box::new(base), span, id);
            } else {
                break;
            }
        }
        Ok(base)
    }
}
