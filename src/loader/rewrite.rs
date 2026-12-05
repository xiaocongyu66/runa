use std::collections::{HashMap, HashSet};

use crate::{
    Position,
    parser::{Expr, ImplItem, MatchPattern, MutationSegment, NodeId, Stmt, TypeName},
};

pub(super) fn shift_spans(statement: &mut Stmt, byte_offset: usize, lines: usize) {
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
        Stmt::Let(binding_name, expr, span, _, _, _) => {
            if let Some(own) = &mut binding_name.own {
                shift_span(own, byte_offset, lines);
            }
            shift_span(span, byte_offset, lines);
            shift_expr_spans(expr, byte_offset, lines);
        }
        Stmt::Assign(_, expr, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(expr, byte_offset, lines);
        }
        Stmt::Print(expr, span) | Stmt::Expr(expr, span) | Stmt::Return(expr, span) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(expr, byte_offset, lines);
        }
        Stmt::Drop { span, .. } => shift_span(span, byte_offset, lines),
        Stmt::Function {
            name_span,
            params,
            return_own,
            body,
            span,
            ..
        } => {
            shift_span(name_span, byte_offset, lines);
            shift_span(span, byte_offset, lines);
            if let Some(own) = return_own {
                shift_span(own, byte_offset, lines);
            }
            for (binding_name, _, span, _) in params {
                if let Some(own) = &mut binding_name.own {
                    shift_span(own, byte_offset, lines);
                }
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
        Stmt::For {
            iterable,
            body,
            span,
            ..
        } => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(iterable, byte_offset, lines);
            for child in body {
                shift_spans(child, byte_offset, lines);
            }
        }
        Stmt::Match { value, arms, span } => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(value, byte_offset, lines);
            for arm in arms {
                shift_span(&mut arm.span, byte_offset, lines);
                match &mut arm.pattern {
                    MatchPattern::Ok { span, .. }
                    | MatchPattern::Err { span, .. }
                    | MatchPattern::Some { span, .. }
                    | MatchPattern::None { span } => {
                        shift_span(span, byte_offset, lines);
                    }
                }
                for child in &mut arm.body {
                    shift_spans(child, byte_offset, lines);
                }
            }
        }
        Stmt::Block(body) => {
            for child in body {
                shift_spans(child, byte_offset, lines);
            }
        }
        Stmt::TypeDecl(decl) => {
            shift_span(&mut decl.name_span, byte_offset, lines);
            shift_span(&mut decl.span, byte_offset, lines);
            for (_, field_span, _) in &mut decl.fields {
                shift_span(field_span, byte_offset, lines);
            }
        }
        Stmt::Trait {
            name_span,
            methods,
            span,
            ..
        } => {
            shift_span(name_span, byte_offset, lines);
            shift_span(span, byte_offset, lines);
            for method in methods {
                shift_span(&mut method.name_span, byte_offset, lines);
            }
        }
        Stmt::Impl {
            type_span,
            trait_span,
            items,
            span,
            ..
        } => {
            shift_span(trait_span, byte_offset, lines);
            shift_span(type_span, byte_offset, lines);
            shift_span(span, byte_offset, lines);
            for item in items {
                match item {
                    ImplItem::AssociatedType {
                        name_span, span, ..
                    } => {
                        shift_span(name_span, byte_offset, lines);
                        shift_span(span, byte_offset, lines);
                    }
                    ImplItem::Method { body, .. } => {
                        for child in body {
                            shift_spans(child, byte_offset, lines);
                        }
                    }
                }
            }
        }
        Stmt::Mutate {
            root_span,
            path,
            value,
            span,
            ..
        } => {
            shift_span(root_span, byte_offset, lines);
            shift_span(span, byte_offset, lines);
            for segment in path {
                match segment {
                    MutationSegment::Field { span, .. } => shift_span(span, byte_offset, lines),
                    MutationSegment::Index { expr, span } => {
                        shift_span(span, byte_offset, lines);
                        shift_expr_spans(expr, byte_offset, lines);
                    }
                }
            }
            shift_expr_spans(value, byte_offset, lines);
        }
        Stmt::Break(position) | Stmt::Continue(position) => shift_position(position, lines),
    }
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
        Expr::Range(start, end, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(start, byte_offset, lines);
            shift_expr_spans(end, byte_offset, lines);
        }
        Expr::Call(_, args, span, _) | Expr::Array(args, span, _) => {
            shift_span(span, byte_offset, lines);
            for arg in args {
                shift_expr_spans(arg, byte_offset, lines);
            }
        }
        Expr::Invoke(callee, args, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(callee, byte_offset, lines);
            for arg in args {
                shift_expr_spans(arg, byte_offset, lines);
            }
        }
        Expr::Closure {
            params,
            return_type: _,
            body,
            ..
        } => {
            for (binding_name, _, span, _) in params {
                if let Some(own) = &mut binding_name.own {
                    shift_span(own, byte_offset, lines);
                }
                shift_span(span, byte_offset, lines);
            }
            for child in body {
                shift_spans(child, byte_offset, lines);
            }
        }
        Expr::Record { fields, span, .. } => {
            shift_span(span, byte_offset, lines);
            for (_, field_span, value) in fields {
                shift_span(field_span, byte_offset, lines);
                shift_expr_spans(value, byte_offset, lines);
            }
        }
        Expr::Field(base, _, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(base, byte_offset, lines);
        }
        Expr::Index(base, index, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(base, byte_offset, lines);
            shift_expr_spans(index, byte_offset, lines);
        }
        Expr::MethodCall {
            receiver,
            args,
            span,
            ..
        } => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(receiver, byte_offset, lines);
            for arg in args {
                shift_expr_spans(arg, byte_offset, lines);
            }
        }
        Expr::Try(inner, span, _) => {
            shift_span(span, byte_offset, lines);
            shift_expr_spans(inner, byte_offset, lines);
        }
    }
}

pub(super) fn rewrite_statement(
    statement: &mut Stmt,
    prefix: &str,
    locals: &HashSet<String>,
    aliases: &HashMap<String, String>,
    next_node: &mut usize,
) {
    let mut rewriter = Rewriter {
        prefix,
        locals,
        aliases,
        next_node,
        scopes: vec![HashSet::new()],
    };
    rewriter.statement(statement);
}

struct Rewriter<'a> {
    prefix: &'a str,
    locals: &'a HashSet<String>,
    aliases: &'a HashMap<String, String>,
    next_node: &'a mut usize,
    scopes: Vec<HashSet<String>>,
}

impl Rewriter<'_> {
    fn push_scope(&mut self) {
        self.scopes.push(HashSet::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn declare(&mut self, name: String) {
        self.scopes
            .last_mut()
            .expect("rewrite scope exists")
            .insert(name);
    }

    fn is_local(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|scope| scope.contains(name))
    }

    fn function_name(&self, name: &str) -> String {
        self.aliases.get(name).cloned().unwrap_or_else(|| {
            if self.locals.contains(name) {
                qualify(self.prefix, name)
            } else {
                name.to_owned()
            }
        })
    }

    fn block(&mut self, body: &mut [Stmt]) {
        self.push_scope();
        for child in body {
            self.statement(child);
        }
        self.pop_scope();
    }

    fn statement(&mut self, statement: &mut Stmt) {
        match statement {
            Stmt::ExportFn { function, .. } => self.statement(function),
            Stmt::Function {
                name,
                function_id,
                params,
                return_type,
                body,
                ..
            } => {
                *name = qualify(self.prefix, name);
                rewrite_id(function_id, self.next_node);
                let saved_scopes = std::mem::replace(&mut self.scopes, vec![HashSet::new()]);
                self.push_scope();
                for (binding_name, parameter_type, _, id) in params {
                    rewrite_id(id, self.next_node);
                    rewrite_type_name(parameter_type, self.prefix);
                    self.declare(binding_name.name.clone());
                }
                rewrite_type_name(return_type, self.prefix);
                for child in body {
                    self.statement(child);
                }
                self.pop_scope();
                self.scopes = saved_scopes;
            }
            Stmt::Let(binding_name, value, _, _, annotation, id) => {
                rewrite_id(id, self.next_node);
                if let Some(annotation) = annotation {
                    rewrite_type_name(annotation, self.prefix);
                }
                self.expr(value);
                self.declare(binding_name.name.clone());
            }
            Stmt::Assign(_, value, _, id) => {
                rewrite_id(id, self.next_node);
                self.expr(value);
            }
            Stmt::Mutate {
                path,
                value,
                node_id,
                ..
            } => {
                rewrite_id(node_id, self.next_node);
                for segment in path {
                    if let MutationSegment::Index { expr, .. } = segment {
                        self.expr(expr);
                    }
                }
                self.expr(value);
            }
            Stmt::Print(value, _) | Stmt::Expr(value, _) | Stmt::Return(value, _) => {
                self.expr(value)
            }
            Stmt::Drop { node_id, .. } => rewrite_id(node_id, self.next_node),
            Stmt::If(condition, yes, no, _) => {
                self.expr(condition);
                self.block(yes);
                if let Some(no) = no {
                    self.block(no);
                }
            }
            Stmt::While(condition, body, _) => {
                self.expr(condition);
                self.block(body);
            }
            Stmt::For { iterable, body, .. } => {
                self.expr(iterable);
                self.push_scope();
                self.block(body);
                self.pop_scope();
            }
            Stmt::Trait { .. } => {}
            Stmt::Impl { items, .. } => {
                for item in items {
                    match item {
                        ImplItem::AssociatedType { .. } => {}
                        ImplItem::Method {
                            function_id,
                            params,
                            return_type,
                            body,
                            ..
                        } => {
                            rewrite_id(function_id, self.next_node);
                            self.push_scope();
                            for (binding_name, parameter_type, _, id) in params {
                                rewrite_id(id, self.next_node);
                                rewrite_type_name(parameter_type, self.prefix);
                                self.declare(binding_name.name.clone());
                            }
                            let _ = return_type;
                            self.block(body);
                            self.pop_scope();
                        }
                    }
                }
            }
            Stmt::Match { value, arms, .. } => {
                self.expr(value);
                for arm in arms {
                    self.push_scope();
                    match &mut arm.pattern {
                        MatchPattern::Ok { name, node_id, .. }
                        | MatchPattern::Err { name, node_id, .. }
                        | MatchPattern::Some { name, node_id, .. } => {
                            rewrite_id(node_id, self.next_node);
                            self.declare(name.clone());
                        }
                        MatchPattern::None { .. } => {}
                    }
                    for child in &mut arm.body {
                        self.statement(child);
                    }
                    self.pop_scope();
                }
            }
            Stmt::Block(body) => self.block(body),
            Stmt::TypeDecl(decl) => {
                decl.name = qualify(self.prefix, &decl.name);
                for (_, _, field_type) in &mut decl.fields {
                    rewrite_type_name(field_type, self.prefix);
                }
            }
            Stmt::Import { .. } | Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        match expr {
            Expr::Range(start, end, _, id) => {
                rewrite_id(id, self.next_node);
                self.expr(start);
                self.expr(end);
            }
            Expr::Call(name, args, _, id) => {
                if !self.is_local(name) {
                    *name = self.function_name(name);
                }
                rewrite_id(id, self.next_node);
                for arg in args {
                    self.expr(arg);
                }
            }
            Expr::Var(name, _, id) => {
                if !self.is_local(name) {
                    *name = self.function_name(name);
                }
                rewrite_id(id, self.next_node);
            }
            Expr::Invoke(callee, args, _, id) => {
                rewrite_id(id, self.next_node);
                self.expr(callee);
                for arg in args {
                    self.expr(arg);
                }
            }
            Expr::Closure {
                params,
                return_type,
                body,
                node_id,
            } => {
                rewrite_id(node_id, self.next_node);
                self.push_scope();
                for (binding_name, parameter_type, _, id) in params {
                    rewrite_id(id, self.next_node);
                    rewrite_type_name(parameter_type, self.prefix);
                    self.declare(binding_name.name.clone());
                }
                rewrite_type_name(return_type, self.prefix);
                for child in body {
                    self.statement(child);
                }
                self.pop_scope();
            }
            Expr::Array(items, _, id) => {
                rewrite_id(id, self.next_node);
                for item in items {
                    self.expr(item);
                }
            }
            Expr::Record {
                name,
                fields,
                node_id,
                ..
            } => {
                *name = qualify(self.prefix, name);
                rewrite_id(node_id, self.next_node);
                for (_, _, value) in fields {
                    self.expr(value);
                }
            }
            Expr::Field(base, _, _, id) => {
                rewrite_id(id, self.next_node);
                self.expr(base);
            }
            Expr::Index(base, index, _, id) => {
                rewrite_id(id, self.next_node);
                self.expr(base);
                self.expr(index);
            }
            Expr::MethodCall {
                receiver,
                args,
                node_id,
                ..
            } => {
                rewrite_id(node_id, self.next_node);
                self.expr(receiver);
                for arg in args {
                    self.expr(arg);
                }
            }
            Expr::Try(inner, _, id) => {
                rewrite_id(id, self.next_node);
                self.expr(inner);
            }
            Expr::UnaryMinus(inner, _) | Expr::UnaryNot(inner, _) => self.expr(inner),
            Expr::Binary(left, _, right, _) => {
                self.expr(left);
                self.expr(right);
            }
            Expr::Int(_, _) | Expr::Bool(_, _) | Expr::Str(_, _) => {}
        }
    }
}

fn rewrite_type_name(ty: &mut TypeName, prefix: &str) {
    match ty {
        TypeName::Named(name) => *name = qualify(prefix, name),
        TypeName::Array(element) => rewrite_type_name(element, prefix),
        TypeName::Result(ok, err) => {
            rewrite_type_name(ok, prefix);
            rewrite_type_name(err, prefix);
        }
        TypeName::Ref(item) | TypeName::WeakRef(item) | TypeName::Option(item) => {
            rewrite_type_name(item, prefix)
        }
        TypeName::Fn(params, result) => {
            for param in params {
                rewrite_type_name(param, prefix);
            }
            rewrite_type_name(result, prefix);
        }
        TypeName::Int | TypeName::Bool | TypeName::String => {}
    }
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}__{name}")
    }
}

fn rewrite_id(id: &mut NodeId, next: &mut usize) {
    id.0 = *next;
    *next += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Vec<Stmt> {
        crate::parser::parse(crate::lexer::scan(source).unwrap()).unwrap()
    }

    #[test]
    fn shifts_method_drop_and_expression_statement_spans() {
        let mut statements = parse("r.set(1)\ndrop(r)");
        shift_spans(&mut statements[0], 10, 2);
        shift_spans(&mut statements[1], 10, 2);
        let Stmt::Expr(
            Expr::MethodCall {
                receiver,
                args,
                span,
                ..
            },
            statement_span,
        ) = &statements[0]
        else {
            panic!("expected method expression statement");
        };
        assert_eq!((span.start, span.end, span.position.line), (10, 18, 3));
        assert_eq!(statement_span.start, span.start);
        assert_eq!(statement_span.end, span.end);
        let Expr::Var(_, receiver_span, _) = receiver.as_ref() else {
            panic!("expected receiver");
        };
        assert_eq!((receiver_span.start, receiver_span.end), (10, 11));
        assert!(matches!(&args[0], Expr::Int(1, span) if span.start == 16 && span.end == 17));
        assert!(matches!(
            &statements[1],
            Stmt::Drop { span, .. }
                if span.start == 19 && span.end == 26 && span.position.line == 4
        ));
    }

    #[test]
    fn shifts_own_binding_parameter_and_return_spans() {
        let source = "let own x = 1\nfn f(own y: Int) -> own Int { return y }";
        let let_own = source.find("own").unwrap();
        let param_own = source.find("own y").unwrap();
        let return_own_offset = source.rfind("own Int").unwrap();
        let mut statements = parse(source);
        shift_spans(&mut statements[0], 100, 5);
        shift_spans(&mut statements[1], 100, 5);

        let Stmt::Let(binding_name, ..) = &statements[0] else {
            panic!("expected let");
        };
        let own = binding_name.own.unwrap();
        assert_eq!(
            (own.start, own.end, own.position.line),
            (let_own + 100, let_own + 103, 6)
        );

        let Stmt::Function {
            params, return_own, ..
        } = &statements[1]
        else {
            panic!("expected function");
        };
        let own = params[0].0.own.unwrap();
        assert_eq!(
            (own.start, own.end, own.position.line),
            (param_own + 100, param_own + 103, 7)
        );
        let own = return_own.unwrap();
        assert_eq!(
            (own.start, own.end, own.position.line),
            (return_own_offset + 100, return_own_offset + 103, 7)
        );
    }

    #[test]
    fn rewrites_new_nodes_without_rewriting_method_names() {
        let mut statements = parse(
            "fn f(r: Ref<Box>) -> Option<Ref<Box>> {\nlet x = r.get()\ndrop(x)\nmatch r.downgrade().upgrade() {\nSome(v) { v.custom(1) }\nNone { }\n}\n}",
        );
        let mut next_node = 0;
        rewrite_statement(
            &mut statements[0],
            "m1",
            &HashSet::new(),
            &HashMap::new(),
            &mut next_node,
        );
        let Stmt::Function {
            name,
            params,
            return_type,
            body,
            ..
        } = &mut statements[0]
        else {
            panic!("expected function");
        };
        assert_eq!(name.as_str(), "m1__f");
        assert!(matches!(
            &params[0].1,
            TypeName::Ref(item)
                if matches!(item.as_ref(), TypeName::Named(name) if name.as_str() == "m1__Box")
        ));
        assert!(matches!(
            &*return_type,
            TypeName::Option(item)
                if matches!(
                    item.as_ref(),
                    TypeName::Ref(inner)
                        if matches!(inner.as_ref(), TypeName::Named(name) if name.as_str() == "m1__Box")
                )
        ));
        assert!(matches!(
            &body[0],
            Stmt::Let(_, Expr::MethodCall { method, .. }, _, _, _, _) if method == "get"
        ));
        assert!(matches!(&body[1], Stmt::Drop { name, .. } if name == "x"));
        let Stmt::Match { value, arms, .. } = &body[2] else {
            panic!("expected match");
        };
        let Expr::MethodCall {
            method, receiver, ..
        } = value
        else {
            panic!("expected upgrade method call");
        };
        assert_eq!(method.as_str(), "upgrade");
        assert!(matches!(
            receiver.as_ref(),
            Expr::MethodCall { method, .. } if method.as_str() == "downgrade"
        ));
        assert!(matches!(
            &arms[0].pattern,
            MatchPattern::Some { node_id, .. } if node_id.0 == 9
        ));
        assert!(matches!(&arms[1].pattern, MatchPattern::None { .. }));
        assert!(matches!(
            &arms[0].body[0],
            Stmt::Expr(Expr::MethodCall { method, .. }, _) if method == "custom"
        ));
        assert_eq!(next_node, 12);
    }

    #[test]
    fn rewrites_closure_function_refs_without_rewriting_captured_locals() {
        let mut statements =
            parse("let f = helper\nlet g = fn(x: Int) -> Int { return helper(x) + x }");
        let locals = HashSet::from(["helper".to_owned()]);
        let mut next_node = 0;
        rewrite_statement(
            &mut statements[0],
            "m1",
            &locals,
            &HashMap::new(),
            &mut next_node,
        );
        rewrite_statement(
            &mut statements[1],
            "m1",
            &locals,
            &HashMap::new(),
            &mut next_node,
        );

        let Stmt::Let(_, Expr::Var(name, _, _), _, _, _, _) = &statements[0] else {
            panic!("expected function reference");
        };
        assert_eq!(name, "m1__helper");

        let Stmt::Let(_, Expr::Closure { body, .. }, _, _, _, _) = &statements[1] else {
            panic!("expected closure");
        };
        let Stmt::Return(Expr::Binary(left, _, right, _), _) = &body[0] else {
            panic!("expected closure return expression");
        };
        assert!(matches!(left.as_ref(), Expr::Call(name, _, _, _) if name == "m1__helper"));
        assert!(matches!(right.as_ref(), Expr::Var(name, _, _) if name == "x"));
    }

    #[test]
    fn local_shadowing_prevents_function_qualification() {
        let mut statements = parse("fn f() -> Int { let helper = 1\nreturn helper }");
        let locals = HashSet::from(["helper".to_owned()]);
        let mut next_node = 0;
        rewrite_statement(
            &mut statements[0],
            "m1",
            &locals,
            &HashMap::new(),
            &mut next_node,
        );
        let Stmt::Function { body, .. } = &mut statements[0] else {
            panic!("expected function");
        };
        let Stmt::Return(Expr::Var(name, _, _), _) = &body[1] else {
            panic!("expected local return");
        };
        assert_eq!(name, "helper");
    }

    #[test]
    fn rewrites_function_type_components() {
        let mut ty = TypeName::Fn(
            vec![TypeName::Named("Point".to_owned())],
            Box::new(TypeName::Array(Box::new(TypeName::Named(
                "Point".to_owned(),
            )))),
        );
        rewrite_type_name(&mut ty, "m1");
        assert!(matches!(
            ty,
            TypeName::Fn(params, result)
                if matches!(params.as_slice(), [TypeName::Named(name)] if name == "m1__Point")
                    && matches!(&*result, TypeName::Array(item)
                        if matches!(&**item, TypeName::Named(name) if name == "m1__Point"))
        ));
    }
}
