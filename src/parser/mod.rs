use crate::{
    Error, Position,
    lexer::{Kind, Token},
};

mod expr;
mod stmt;
#[cfg(test)]
mod tests;
mod types;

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
    Invoke(Box<Expr>, Vec<Expr>, crate::Span, NodeId),
    Closure {
        params: Vec<(BindingName, TypeName, crate::Span, NodeId)>,
        return_type: TypeName,
        body: Vec<Stmt>,
        node_id: NodeId,
    },
    Array(Vec<Expr>, crate::Span, NodeId),
    Record {
        name: String,
        fields: Vec<(String, crate::Span, Expr)>,
        span: crate::Span,
        node_id: NodeId,
    },
    Field(Box<Expr>, String, crate::Span, NodeId),
    Index(Box<Expr>, Box<Expr>, crate::Span, NodeId),
    Range(Box<Expr>, Box<Expr>, crate::Span, NodeId),
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        args: Vec<Expr>,
        span: crate::Span,
        node_id: NodeId,
    },
    Try(Box<Expr>, crate::Span, NodeId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeName {
    Int,
    Bool,
    String,
    Named(String),
    Array(Box<TypeName>),
    Result(Box<TypeName>, Box<TypeName>),
    Ref(Box<TypeName>),
    WeakRef(Box<TypeName>),
    Option(Box<TypeName>),
    Fn(Vec<TypeName>, Box<TypeName>),
}

#[derive(Clone, Debug)]
pub enum MutationSegment {
    Field { name: String, span: crate::Span },
    Index { expr: Expr, span: crate::Span },
}

#[derive(Clone, Debug)]
pub enum MatchPattern {
    Ok {
        name: String,
        span: crate::Span,
        node_id: NodeId,
    },
    Err {
        name: String,
        span: crate::Span,
        node_id: NodeId,
    },
    Some {
        name: String,
        span: crate::Span,
        node_id: NodeId,
    },
    None {
        span: crate::Span,
    },
}

#[derive(Clone, Debug)]
pub struct TraitMethodSig {
    /// Declared with the implicit `self` receiver left out, matching how the
    /// existing method calls pass the receiver as the first operand.
    pub name: String,
    pub name_span: crate::Span,
    pub params: Vec<TypeName>,
    pub result: TypeName,
}

/// One member of an `impl` block: either an associated type binding or a
/// method. Order is preserved because a trait may reference `Self::Item`
/// before the body that binds it is type-checked.
#[derive(Clone, Debug)]
pub enum ImplItem {
    AssociatedType {
        name: String,
        name_span: crate::Span,
        ty: TypeName,
        span: crate::Span,
    },
    Method {
        name: String,
        name_span: crate::Span,
        function_id: NodeId,
        params: Vec<(BindingName, TypeName, crate::Span, NodeId)>,
        return_type: TypeName,
        body: Vec<Stmt>,
        span: crate::Span,
    },
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    pub body: Vec<Stmt>,
    pub span: crate::Span,
}

#[derive(Clone, Debug)]
pub struct RecordDecl {
    pub name: String,
    pub name_span: crate::Span,
    pub fields: Vec<(String, crate::Span, TypeName)>,
    pub span: crate::Span,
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
pub struct BindingName {
    pub name: String,
    pub own: Option<crate::Span>,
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
    Let(
        BindingName,
        Expr,
        crate::Span,
        bool,
        Option<TypeName>,
        NodeId,
    ),
    Assign(String, Expr, crate::Span, NodeId),
    Mutate {
        root: String,
        root_span: crate::Span,
        path: Vec<MutationSegment>,
        value: Expr,
        span: crate::Span,
        node_id: NodeId,
    },
    Print(Expr, crate::Span),
    Expr(Expr, crate::Span),
    Drop {
        name: String,
        span: crate::Span,
        node_id: NodeId,
    },
    While(Expr, Vec<Stmt>, crate::Span),
    If(Expr, Vec<Stmt>, Option<Vec<Stmt>>, crate::Span),
    Match {
        value: Expr,
        arms: Vec<MatchArm>,
        span: crate::Span,
    },
    Break(Position),
    Continue(Position),
    Block(Vec<Stmt>),
    TypeDecl(RecordDecl),
    For {
        binding: BindingName,
        iterable: Expr,
        body: Vec<Stmt>,
        span: crate::Span,
        /// Identity of the binding `binding` declares, looked up the same way a
        /// `let` binding is.
        node_id: NodeId,
        /// Identities of the loop's own storage: the iterable snapshot and the
        /// counter. The semantic layer declares a hidden binding for each so
        /// the compiler can allocate slots the scope teardown will release.
        temp_ids: Vec<NodeId>,
    },
    Trait {
        name: String,
        name_span: crate::Span,
        methods: Vec<TraitMethodSig>,
        span: crate::Span,
    },
    Impl {
        trait_name: String,
        trait_span: crate::Span,
        type_name: crate::parser::TypeName,
        type_span: crate::Span,
        items: Vec<ImplItem>,
        span: crate::Span,
    },
    Function {
        name: String,
        name_span: crate::Span,
        function_id: NodeId,
        params: Vec<(BindingName, TypeName, crate::Span, NodeId)>,
        return_type: TypeName,
        return_own: Option<crate::Span>,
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
}

fn span_of(token: &Token) -> crate::Span {
    crate::Span {
        start: token.start,
        end: token.end,
        position: token.position,
    }
}
