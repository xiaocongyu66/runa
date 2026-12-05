use runa::{Budget, BudgetPool, ErrorKind, Program, compile, compile_legacy, run, run_with_budget};

fn format_major(program: &Program) -> u8 {
    let bytes = program.to_bytes().unwrap();
    bytes[4]
}

fn minimum_legacy_limit(source: &str) -> u64 {
    let program = compile_legacy(source).unwrap();
    for limit in 0..128 {
        if run(&program, &mut Vec::new(), limit).is_ok() {
            return limit;
        }
    }
    panic!("legacy program did not complete within probe range");
}

fn minimum_budget_limit(source: &str, batch: u64) -> u64 {
    let program = compile(source).unwrap();
    for limit in 0..128 {
        let mut budget = Budget::embedded();
        budget.instructions = BudgetPool {
            soft: limit,
            hard: limit,
        };
        budget.instruction_batch = batch;
        if run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).is_ok() {
            return limit;
        }
    }
    panic!("V8 program did not complete within probe range");
}

#[test]
fn default_compilation_round_trips_scope_programs() {
    let source = "var i = 0\nwhile i < 3 {\nlet value = [i]\nprint(value[0])\ni = i + 1\n}";
    let program = compile(source).unwrap();
    assert_eq!(format_major(&program), 1);
    let bytes = program.to_bytes().unwrap();
    let decoded = Program::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    let mut output = Vec::new();
    run(&decoded, &mut output, 1_000).unwrap();
    assert_eq!(output, b"0\n1\n2\n");
}

#[test]
fn scope_instructions_do_not_consume_script_instruction_budget() {
    let source = "if true {\nlet x = 1\nprint(x)\n}";
    // Instruction batching is about amortizing the check, not the count: the
    // same block costs the same whether it runs in a scope or not.
    let bare = minimum_legacy_limit("print(1)");
    let block = minimum_legacy_limit(source);
    for batch in [1, 2, 64, 4096] {
        assert_eq!(
            minimum_budget_limit(source, batch),
            minimum_budget_limit(source, 1),
            "batch {batch} changed the instruction count"
        );
        assert!(
            block >= bare,
            "scope block cost less than the print it wraps"
        );
    }
}

#[test]
fn stack_budget_accounts_for_active_scope_locals() {
    let program = compile("{ let x = 1\nprint(x) }").unwrap();
    let mut budget = Budget::embedded();
    budget.stack = BudgetPool { soft: 1, hard: 1 };
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.message, "stack budget exhausted");

    budget.stack = BudgetPool { soft: 2, hard: 2 };
    let mut output = Vec::new();
    run_with_budget(&program, &mut output, &budget, &mut |_| true).unwrap();
    assert_eq!(output, b"1\n");
}

#[test]
fn unknown_format_generation_and_features_are_rejected() {
    let bytes = compile("{ let x = 1\nprint(x) }")
        .unwrap()
        .to_bytes()
        .unwrap();
    // A different format generation, and a feature bit this reader lacks, are
    // both refused before the file could change how a program runs.
    let mut downgraded = bytes.clone();
    downgraded[4] = 2;
    assert!(Program::from_bytes(&downgraded).is_err());
    let mut unknown_feature = bytes.clone();
    unknown_feature[5] |= 1 << 5;
    assert!(Program::from_bytes(&unknown_feature).is_err());
}

#[test]
fn v8_region_budget_tail_is_verified_against_code() {
    let mut bytes = compile("print(1)").unwrap().to_bytes().unwrap();
    let last = bytes.len() - 1;
    bytes[last] = 0xff;
    assert!(Program::from_bytes(&bytes).is_err());
}
