use runa::{
    Budget, BudgetDimension, BudgetPool, BudgetScopeKind, ErrorKind, compile, run, run_with_budget,
};

fn minimum_legacy_limit(source: &str) -> u64 {
    let program = compile(source).unwrap();
    for limit in 0..64 {
        if run(&program, &mut Vec::new(), limit).is_ok() {
            return limit;
        }
    }
    panic!("program did not complete within probe range");
}

fn minimum_budget_limit(source: &str, batch: u64) -> u64 {
    let program = compile(source).unwrap();
    for limit in 0..64 {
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
    panic!("program did not complete within probe range");
}

#[test]
fn instruction_batch_preserves_the_exact_legacy_boundary() {
    let source = "print(1)";
    let legacy = minimum_legacy_limit(source);
    for batch in [1, 2, 64, 4096] {
        assert_eq!(minimum_budget_limit(source, batch), legacy, "batch {batch}");
    }
}

#[test]
fn budget_report_counts_executed_instructions_and_soft_warning_can_continue() {
    let program = compile("print(1)").unwrap();
    let hard = minimum_legacy_limit("print(1)");
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool { soft: 0, hard };
    budget.instruction_batch = 64;
    let mut warnings = Vec::new();
    let report = run_with_budget(&program, &mut Vec::new(), &budget, &mut |warning| {
        warnings.push(warning);
        true
    })
    .unwrap();
    assert_eq!(report.instructions_executed, hard);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].dimension, BudgetDimension::Instructions);
    assert_eq!(warnings[0].scope.kind, BudgetScopeKind::Run);
    assert_eq!(warnings[0].used, hard);
    assert_eq!(warnings[0].soft, 0);
    assert_eq!(warnings[0].hard, hard);
}

#[test]
fn soft_warning_can_abort_at_the_current_instruction() {
    let program = compile("while true { }").unwrap();
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool { soft: 1, hard: 100 };
    budget.instruction_batch = 4;
    let mut warnings = Vec::new();
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |warning| {
        warnings.push(warning);
        false
    })
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.message, "instruction budget exhausted");
    let detail = error.resource_detail().unwrap();
    assert_eq!(detail.scope.kind, BudgetScopeKind::Run);
    assert_eq!(detail.dimension, BudgetDimension::Instructions);
    assert_eq!(detail.requested, 1);
    assert_eq!(detail.limit, 100);
    assert!(detail.remaining >= detail.requested);
    assert_eq!(detail.remaining, 100);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].dimension, BudgetDimension::Instructions);
}

#[test]
fn exhausted_budget_detail_reports_the_unreserved_balance() {
    let program = compile("print(1)").unwrap();
    let hard = minimum_legacy_limit("print(1)");
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool {
        soft: hard - 1,
        hard: hard - 1,
    };
    budget.instruction_batch = 1;
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_err();
    let detail = error.resource_detail().unwrap();
    assert_eq!(detail.requested, 1);
    assert_eq!(detail.remaining, 0);
    assert_eq!(detail.limit, hard - 1);

    let error = run(&program, &mut Vec::new(), hard - 1).unwrap_err();
    assert_eq!(error.message, "instruction limit exceeded");
    assert!(error.resource_detail().is_none());
}

#[test]
fn invalid_budget_configuration_is_rejected_before_execution() {
    let program = compile("print(1)").unwrap();
    let mut budget = Budget::embedded();
    budget.instruction_batch = 0;
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.message, "invalid budget configuration");

    budget = Budget::embedded();
    budget.instructions.soft = budget.instructions.hard + 1;
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.message, "invalid budget configuration");
}
