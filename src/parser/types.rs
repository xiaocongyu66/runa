use super::{Parser, TypeName};
use crate::{Error, lexer::Kind};

impl Parser {
    pub(super) fn type_name(&mut self) -> Result<TypeName, Error> {
        if self.eat(&Kind::LeftBracket) {
            let item = self.type_name()?;
            if !self.eat(&Kind::RightBracket) {
                return self.error("expected `]` after array type");
            }
            return Ok(TypeName::Array(Box::new(item)));
        }
        let token = self.bump();
        if matches!(token.kind, Kind::Ident(ref name) if name == "own") {
            return Err(Error::at_span(
                crate::ErrorKind::Syntax,
                super::span_of(&token),
                "`own` is a binding modifier, not a type",
            ));
        }
        match token.kind {
            Kind::Ident(name) if name == "Int" => Ok(TypeName::Int),
            Kind::Ident(name) if name == "Bool" => Ok(TypeName::Bool),
            Kind::Ident(name) if name == "String" => Ok(TypeName::String),
            Kind::Ident(name) if name == "Result" => {
                if !self.eat(&Kind::Less) {
                    return self.error("expected `<` after Result");
                }
                let ok = self.type_name()?;
                if !self.eat(&Kind::Comma) {
                    return self.error("expected `,` between Result type arguments");
                }
                let err = self.type_name()?;
                if !self.eat(&Kind::Greater) {
                    return self.error("expected `>` after Result type arguments");
                }
                Ok(TypeName::Result(Box::new(ok), Box::new(err)))
            }
            Kind::Ident(name) if name == "Ref" => {
                let item = self.single_type_argument("Ref")?;
                Ok(TypeName::Ref(Box::new(item)))
            }
            Kind::Ident(name) if name == "WeakRef" => {
                let item = self.single_type_argument("WeakRef")?;
                Ok(TypeName::WeakRef(Box::new(item)))
            }
            Kind::Ident(name) if name == "Option" => {
                let item = self.single_type_argument("Option")?;
                Ok(TypeName::Option(Box::new(item)))
            }
            Kind::Fn => {
                if !self.eat(&Kind::LeftParen) {
                    return self.error("expected `(` after fn type");
                }
                let mut params = Vec::new();
                if !matches!(self.current().kind, Kind::RightParen) {
                    loop {
                        params.push(self.type_name()?);
                        if !self.eat(&Kind::Comma) {
                            break;
                        }
                    }
                }
                if !self.eat(&Kind::RightParen) {
                    return self.error("expected `)` after fn type parameters");
                }
                if !self.eat(&Kind::Arrow) {
                    return self.error("expected `->` and result type after fn type parameters");
                }
                let result = self.type_name()?;
                Ok(TypeName::Fn(params, Box::new(result)))
            }
            Kind::Ident(name) => Ok(TypeName::Named(name)),
            _ => self.error("expected type name"),
        }
    }

    fn single_type_argument(&mut self, name: &str) -> Result<TypeName, Error> {
        if !self.eat(&Kind::Less) {
            return self.error(&format!("expected `<` after {name}"));
        }
        let item = self.type_name()?;
        if !self.eat(&Kind::Greater) {
            return self.error(&format!("expected `>` after {name} type argument"));
        }
        Ok(item)
    }
}
