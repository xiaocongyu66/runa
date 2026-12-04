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
fn parses_record_literal_and_mutation_paths() {
    let statements = parse_source(
        "type Point = { x: Int, y: Int }\nvar p = Point { x: 1, y: 2 }\np.x = 3\np.items[0].x = 4",
    )
    .unwrap();
    assert!(matches!(
        &statements[1],
        Stmt::Let(_, Expr::Record { .. }, _, true, _, _)
    ));
    assert!(
        matches!(&statements[2], Stmt::Mutate { path, .. } if matches!(path.as_slice(), [MutationSegment::Field { .. }]))
    );
    assert!(matches!(&statements[3], Stmt::Mutate { path, .. } if path.len() == 3));
}

#[test]
fn parses_result_try_and_match() {
    let statements = parse_source(
        "fn f(x: Result<Int, String>) -> Result<Int, String> {\nlet y = x?\nmatch x {\nOk(v) { print(v) }\nErr(e) { print(e) }\n}\nreturn Ok(y)\n}",
    )
    .unwrap();
    let Stmt::Function {
        body, return_type, ..
    } = &statements[0]
    else {
        panic!("expected function");
    };
    assert!(matches!(return_type, TypeName::Result(..)));
    assert!(matches!(&body[0], Stmt::Let(_, Expr::Try(..), _, _, _, _)));
    let Stmt::Match { arms, .. } = &body[1] else {
        panic!("expected match");
    };
    assert_eq!(arms.len(), 2);
    assert!(matches!(arms[0].pattern, MatchPattern::Ok { .. }));
    assert!(matches!(arms[1].pattern, MatchPattern::Err { .. }));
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

#[test]
fn parses_reference_and_option_types() {
    let statements = parse_source(
        "fn f(r: Ref<Int>, w: WeakRef<Ref<Int>>, o: Option<Result<Int, String>>) -> Option<Ref<Int>> { return w.upgrade() }",
    )
    .unwrap();
    let Stmt::Function {
        params,
        return_type,
        ..
    } = &statements[0]
    else {
        panic!("expected function");
    };
    assert_eq!(params[0].1, TypeName::Ref(Box::new(TypeName::Int)));
    assert_eq!(
        params[1].1,
        TypeName::WeakRef(Box::new(TypeName::Ref(Box::new(TypeName::Int))))
    );
    assert_eq!(
        params[2].1,
        TypeName::Option(Box::new(TypeName::Result(
            Box::new(TypeName::Int),
            Box::new(TypeName::String),
        )))
    );
    assert_eq!(
        *return_type,
        TypeName::Option(Box::new(TypeName::Ref(Box::new(TypeName::Int))))
    );
}

#[test]
fn parses_method_calls_and_expression_statements() {
    let statements = parse_source("r.set(2)\nr.downgrade().upgrade()\nr.custom(1)").unwrap();
    let Stmt::Expr(Expr::MethodCall { method, args, .. }, statement_span) = &statements[0] else {
        panic!("expected method expression statement");
    };
    assert_eq!(method, "set");
    assert_eq!(args.len(), 1);
    assert_eq!((statement_span.start, statement_span.end), (0, 8));
    let Stmt::Expr(Expr::MethodCall { receiver, .. }, _) = &statements[1] else {
        panic!("expected chained method expression statement");
    };
    assert!(matches!(
        receiver.as_ref(),
        Expr::MethodCall { method, .. } if method == "downgrade"
    ));
    assert!(matches!(
        &statements[2],
        Stmt::Expr(Expr::MethodCall { method, .. }, _) if method == "custom"
    ));
}

#[test]
fn parses_general_expression_statements() {
    let statements = parse_source("1 + 2\nfoo(1)\n[1, 2]").unwrap();
    assert!(matches!(&statements[0], Stmt::Expr(Expr::Binary(..), _)));
    assert!(matches!(
        &statements[1],
        Stmt::Expr(Expr::Call(name, _, _, _), _) if name == "foo"
    ));
    assert!(matches!(&statements[2], Stmt::Expr(Expr::Array(..), _)));
}

#[test]
fn method_nodes_keep_spans_and_unique_ids() {
    let statements = parse_source("r.set(2)").unwrap();
    let Stmt::Expr(
        Expr::MethodCall {
            receiver, node_id, ..
        },
        _,
    ) = &statements[0]
    else {
        panic!("expected method expression statement");
    };
    assert!(matches!(receiver.as_ref(), Expr::Var(_, _, id) if *id == crate::parser::NodeId(0)));
    assert_eq!(*node_id, crate::parser::NodeId(1));
}

#[test]
fn drop_is_contextual_and_requires_a_simple_name() {
    let statements = parse_source("drop(r)\nlet x = drop(r)").unwrap();
    assert!(matches!(
        &statements[0],
        Stmt::Drop { name, .. } if name == "r"
    ));
    assert!(matches!(
        &statements[1],
        Stmt::Let(_, Expr::Call(name, _, _, _), _, _, _, _) if name == "drop"
    ));
    for source in ["drop()", "drop(p.x)", "drop(r, s)"] {
        assert_eq!(
            parse_source(source).unwrap_err().kind(),
            crate::ErrorKind::Syntax
        );
    }
}

#[test]
fn drop_remains_an_ordinary_identifier_outside_statement_position() {
    let statements = parse_source("var drop = 1\ndrop = 2\nprint(drop)").unwrap();
    assert!(matches!(&statements[1], Stmt::Assign(name, _, _, _) if name == "drop"));
    assert!(matches!(
        &statements[2],
        Stmt::Print(Expr::Var(name, _, _), _) if name == "drop"
    ));
}

#[test]
fn parses_some_and_none_match_patterns() {
    let statements =
        parse_source("match x {\nSome(value) { print(value) }\nNone { print(0) }\n}").unwrap();
    let Stmt::Match { arms, .. } = &statements[0] else {
        panic!("expected match");
    };
    assert_eq!(arms.len(), 2);
    assert!(matches!(
        &arms[0].pattern,
        MatchPattern::Some { name, .. } if name == "value"
    ));
    assert!(matches!(arms[1].pattern, MatchPattern::None { .. }));
}

#[test]
fn legacy_assignment_node_ids_and_record_fields_are_unchanged() {
    let statements = parse_source(
        "type Box = { get: Int, set: Int }\nvar b = Box { get: 1, set: 2 }\nb.get = 3\nprint(b.set)",
    )
    .unwrap();
    let Stmt::Let(_, Expr::Record { node_id, .. }, _, _, _, let_id) = &statements[1] else {
        panic!("expected record declaration");
    };
    assert_eq!(*let_id, crate::parser::NodeId(0));
    assert_eq!(*node_id, crate::parser::NodeId(1));
    assert!(matches!(
        &statements[2],
        Stmt::Mutate { node_id, path, .. }
            if *node_id == crate::parser::NodeId(2)
                && matches!(path.as_slice(), [MutationSegment::Field { name, .. }] if name == "get")
    ));
    assert!(matches!(
        &statements[3],
        Stmt::Print(Expr::Field(_, name, _, _), _) if name == "set"
    ));
}

#[test]
fn parses_own_binding_parameter_and_return_modifiers_with_spans() {
    let source = "let own values = [1]\nfn take(own xs: [Int]) -> own [Int] { return xs }";
    let statements = parse_source(source).unwrap();
    let Stmt::Let(binding, _, _, false, _, _) = &statements[0] else {
        panic!("expected own let");
    };
    assert_eq!(binding.name, "values");
    assert_eq!(
        binding.own,
        Some(crate::Span {
            start: 4,
            end: 7,
            position: crate::Position { line: 1, column: 5 },
        })
    );
    let Stmt::Function {
        params,
        return_type,
        return_own,
        ..
    } = &statements[1]
    else {
        panic!("expected function");
    };
    assert_eq!(params[0].0.name, "xs");
    assert_eq!(
        params[0].0.own.unwrap().start,
        source.find("own xs").unwrap()
    );
    assert_eq!(
        return_own.unwrap().start,
        source.rfind("own [Int]").unwrap()
    );
    assert!(matches!(return_type, TypeName::Array(item) if **item == TypeName::Int));
}

#[test]
fn own_modifier_syntax_rejects_var_and_type_positions() {
    for source in [
        "var own x = 1",
        "let x: own Int = 1",
        "let x: [own Int] = [1]",
        "fn f(x: own Int) -> Int { return 0 }",
        "fn f() -> own own Int { return 1 }",
        "let own own x = 1",
        "let own own = 1",
        "fn f(own own: Int) -> Int { return 0 }",
        "type Box = { value: own Int }",
    ] {
        assert_eq!(
            parse_source(source).unwrap_err().kind(),
            crate::ErrorKind::Syntax,
            "{source}"
        );
    }
    assert!(parse_source("let own = 1").is_ok());
}

#[test]
fn parses_closure_literals_function_types_and_indirect_calls() {
    let statements = parse_source(
        "let f = fn(x: Int) -> Int { return x }\nlet g: fn(Int) -> fn(Int) -> Int = f\nlet fs: [fn(Int) -> Int] = [f]\nprint(fs[0](2))\nfn() -> Int { return 3 }",
    )
    .unwrap();
    let Stmt::Let(
        _,
        Expr::Closure {
            params,
            return_type,
            body,
            ..
        },
        _,
        _,
        _,
        _,
    ) = &statements[0]
    else {
        panic!("expected closure literal");
    };
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].1, TypeName::Int);
    assert_eq!(*return_type, TypeName::Int);
    assert!(matches!(&body[0], Stmt::Return(..)));
    let Stmt::Let(_, _, _, _, Some(TypeName::Fn(params, result)), _) = &statements[1] else {
        panic!("expected function type annotation");
    };
    assert_eq!(params, &vec![TypeName::Int]);
    assert_eq!(
        **result,
        TypeName::Fn(vec![TypeName::Int], Box::new(TypeName::Int))
    );
    assert!(matches!(
        &statements[3],
        Stmt::Print(Expr::Invoke(callee, _, _, _), _)
            if matches!(callee.as_ref(), Expr::Index(..))
    ));
    assert!(matches!(
        &statements[4],
        Stmt::Expr(Expr::Closure { .. }, _)
    ));
}

#[test]
fn closure_syntax_rejects_own_parameters_and_results() {
    for source in [
        "let f = fn(own x: Int) -> Int { return x }",
        "let f = fn(x: Int) -> own Int { return x }",
        "let f = fn(x: Int) { return x }",
        "let f = fn(Int) -> Int { return 1 }",
    ] {
        assert_eq!(
            parse_source(source).unwrap_err().kind(),
            crate::ErrorKind::Syntax
        );
    }
}

#[test]
fn reference_type_syntax_rejects_wrong_arity() {
    for source in [
        "var x: Ref<Int, Bool> = 1",
        "var x: WeakRef<> = 1",
        "var x: Option<Int = 1",
    ] {
        assert_eq!(
            parse_source(source).unwrap_err().kind(),
            crate::ErrorKind::Syntax
        );
    }
}
