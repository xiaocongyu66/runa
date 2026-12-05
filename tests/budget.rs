use runa::{
    Budget, BudgetDimension, BudgetExhausted, BudgetPool, BudgetScopeKind, ErrorKind, compile, run,
    run_with_budget, run_with_limits,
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
fn stack_soft_warning_reports_the_active_slot_scope() {
    let program = compile("var xs = [1, 2, 3, 4]\nprint(xs[0])").unwrap();
    let hard = minimum_legacy_limit("var xs = [1, 2, 3, 4]\nprint(xs[0])");
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool { soft: 0, hard };
    budget.stack = BudgetPool { soft: 1, hard: 10 };
    let mut warnings = Vec::new();
    let _ = run_with_budget(&program, &mut Vec::new(), &budget, &mut |warning| {
        warnings.push(warning);
        true
    });
    let stack_warning = warnings
        .iter()
        .find(|warning| warning.dimension == BudgetDimension::Stack);
    assert!(stack_warning.is_some(), "expected a stack soft warning");
    assert_eq!(stack_warning.unwrap().hard, 10);
}

#[test]
fn time_budget_is_optional_and_does_not_affect_short_programs() {
    let program = compile("print(1)").unwrap();
    let hard = minimum_legacy_limit("print(1)");
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool { soft: hard, hard };
    budget.stack = BudgetPool {
        soft: 100,
        hard: 100,
    };
    budget.time = Some(BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    });
    let mut output = Vec::new();
    let report = run_with_budget(&program, &mut output, &budget, &mut |_| true).unwrap();
    assert_eq!(report.instructions_executed, hard);
    assert_eq!(output, b"1\n");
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

/// Smallest shared memory total that lets `source` finish.
fn minimum_shared_memory(source: &str) -> Option<u64> {
    const LADDER: [u64; 24] = [
        0, 1, 16, 32, 48, 64, 80, 96, 112, 128, 144, 160, 176, 192, 208, 224, 240, 256, 288, 320,
        384, 512, 1024, 4096,
    ];
    let program = compile(source).unwrap();
    for total in LADDER {
        let mut budget = Budget::embedded();
        budget.instructions = BudgetPool {
            soft: u64::MAX,
            hard: u64::MAX,
        };
        budget.stack = BudgetPool {
            soft: 1_000_000,
            hard: 1_000_000,
        };
        budget.memory = BudgetPool {
            soft: total,
            hard: total,
        };
        budget.instruction_batch = 1;
        if run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).is_ok() {
            return Some(total);
        }
    }
    None
}

#[test]
fn shared_memory_budget_spans_arena_and_rc_pools() {
    // Each pool on its own needs far less than the combined program, so if the
    // limits were independent allowances the combined program would fit too.
    // The shared total instead covers the sum, which is what the user asked for.
    let arena_only = minimum_shared_memory("var xs = [1, 2, 3, 4, 5, 6, 7, 8]");
    let rc_only = minimum_shared_memory("var r = ref(1)");
    let both = minimum_shared_memory(
        "var r = ref(1)\nvar xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(r.get())\nprint(xs[0])",
    );
    let (Some(arena_only), Some(rc_only), Some(both)) = (arena_only, rc_only, both) else {
        panic!("expected every probe to finish within the shared budget range");
    };
    assert!(
        both > arena_only.max(rc_only),
        "combined {both} should exceed the larger single pool {arena_only}/{rc_only}"
    );

    // At the smaller of the two single-pool totals the combined program must be
    // rejected, which only happens when one total governs both pools.
    let tight = arena_only.min(rc_only);
    let program =
        compile("var r = ref(1)\nvar xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(r.get())\nprint(xs[0])")
            .unwrap();
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    budget.stack = BudgetPool {
        soft: 1_000_000,
        hard: 1_000_000,
    };
    budget.memory = BudgetPool {
        soft: tight,
        hard: tight,
    };
    budget.instruction_batch = 1;
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    let detail = error.resource_detail().unwrap();
    assert_eq!(detail.dimension, BudgetDimension::Memory);
    assert_eq!(detail.limit, tight);
}

#[test]
fn shared_memory_hard_exhaustion_reports_memory_detail() {
    let program = compile("var xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(xs[0])").unwrap();
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    budget.memory = BudgetPool { soft: 0, hard: 0 };
    budget.instruction_batch = 1;
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    let detail: &BudgetExhausted = error.resource_detail().unwrap();
    assert_eq!(detail.dimension, BudgetDimension::Memory);
    assert_eq!(detail.limit, 0);
    assert_eq!(detail.remaining, 0);
    assert_eq!(detail.scope.kind, BudgetScopeKind::Run);
}

#[test]
fn shared_memory_soft_warning_can_continue_or_abort() {
    let source = "var xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(xs[0])";
    let program = compile(source).unwrap();
    let enough = minimum_shared_memory(source).expect("program fits a shared budget");

    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    budget.instruction_batch = 1;
    // A threshold below the actual peak is crossed while the array is live.
    budget.memory = BudgetPool {
        soft: 1,
        hard: enough,
    };
    let mut warnings = Vec::new();
    run_with_budget(&program, &mut Vec::new(), &budget, &mut |warning| {
        warnings.push(warning);
        true
    })
    .unwrap();
    let memory = warnings
        .iter()
        .find(|warning| warning.dimension == BudgetDimension::Memory)
        .expect("expected a memory soft warning");
    assert_eq!(memory.hard, enough);

    // The host can also refuse to continue at the same threshold.
    let error = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| false).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    let detail = error.resource_detail().unwrap();
    assert_eq!(detail.dimension, BudgetDimension::Memory);
}

#[test]
fn legacy_run_wrappers_keep_independent_pool_limits() {
    // A run large enough to matter must still fail at its own arena limit rather
    // than at a shared total that the legacy API never configured.
    let program = compile("var xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(xs[0])").unwrap();
    let error = run_with_limits(&program, &mut Vec::new(), 1_000_000, 1_000_000, 8).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
    assert_eq!(error.message, "arena quota exceeded");
    assert!(error.resource_detail().is_none());
}

#[test]
fn shared_memory_budget_is_live_not_cumulative() {
    // A long loop allocates far more than the shared total across its run, but
    // each iteration reclaims its scope. The total governs simultaneous live
    // memory, not the sum of everything ever allocated, so this must succeed.
    let program =
        compile("var i = 0\nwhile i < 10_000 {\n    let values = [1, 2, 3, 4]\n    i = i + 1\n}")
            .unwrap();
    let mut budget = Budget::embedded();
    budget.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    budget.stack = BudgetPool {
        soft: 1_000_000,
        hard: 1_000_000,
    };
    // 10_000 iterations of an 80-byte array would exhaust a cumulative budget.
    budget.memory = BudgetPool {
        soft: 256,
        hard: 256,
    };
    budget.instruction_batch = 4096;
    let report = run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap();
    // The loop ran to completion, so reclaiming freed the total for reuse.
    assert!(
        report.instructions_executed > 10_000,
        "loop did not complete: {} instructions",
        report.instructions_executed
    );
}

#[test]
fn shared_memory_budget_is_isolated_between_runs() {
    // A failed run must not leak its accounting into the next run of the same
    // program. The same Program must be re-runnable with a fresh total.
    let source = "var xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(xs[0])";
    let program = compile(source).unwrap();

    let mut tiny = Budget::embedded();
    tiny.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    tiny.memory = BudgetPool { soft: 0, hard: 0 };
    tiny.instruction_batch = 1;
    let error = run_with_budget(&program, &mut Vec::new(), &tiny, &mut |_| true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);

    let mut generous = Budget::embedded();
    generous.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    generous.instruction_batch = 1;
    let mut output = Vec::new();
    run_with_budget(&program, &mut output, &generous, &mut |_| true).unwrap();
    assert_eq!(output, b"1\n");
}

#[test]
fn shared_budget_rejection_never_masks_a_pool_quota_error() {
    // With a shared ledger the pools do not run their own limit, so a rejection
    // always carries the structured Memory detail. A legacy run has no ledger,
    // so the same failure surfaces as the pool's own message with no detail.
    // Together these pin down the "exactly one authority" rule.
    let source = "var xs = [1, 2, 3, 4, 5, 6, 7, 8]\nprint(xs[0])";
    let program = compile(source).unwrap();

    let mut shared = Budget::embedded();
    shared.instructions = BudgetPool {
        soft: u64::MAX,
        hard: u64::MAX,
    };
    shared.memory = BudgetPool { soft: 0, hard: 0 };
    shared.instruction_batch = 1;
    let error = run_with_budget(&program, &mut Vec::new(), &shared, &mut |_| true).unwrap_err();
    assert_eq!(error.message, "shared memory budget exhausted");
    assert_eq!(
        error.resource_detail().unwrap().dimension,
        BudgetDimension::Memory
    );

    // Legacy wrappers keep their own wording and never attach a detail.
    let legacy = run_with_limits(&program, &mut Vec::new(), 1_000_000, 1_000_000, 8).unwrap_err();
    assert_eq!(legacy.message, "arena quota exceeded");
    assert!(legacy.resource_detail().is_none());
}

#[test]
fn ref_held_aggregates_and_strings_return_their_shared_bytes() {
    // Releasing the last reference to an aggregate or runtime string moves the
    // object out of its external owner. That is a real release point, so the
    // shared total must come back — otherwise every ref-held value drains the
    // budget even though nothing stays alive.
    let sources = [
        "var i = 0\nwhile i < 200 {\n    var r = ref([1, 2, 3, 4, 5, 6, 7, 8])\n    drop(r)\n    i = i + 1\n}",
        "var i = 0\nwhile i < 200 {\n    var r = ref(slice(\"abcdefghijklmnopqrstuvwxyz\", 0, 20))\n    drop(r)\n    i = i + 1\n}",
    ];
    for source in sources {
        let program = compile(source).unwrap();
        let mut budget = Budget::embedded();
        budget.instructions = BudgetPool {
            soft: u64::MAX,
            hard: u64::MAX,
        };
        budget.stack = BudgetPool {
            soft: 1_000_000,
            hard: 1_000_000,
        };
        // Sized for one live value, not two hundred of them.
        budget.memory = BudgetPool {
            soft: 256,
            hard: 256,
        };
        budget.instruction_batch = 1;
        run_with_budget(&program, &mut Vec::new(), &budget, &mut |_| true).unwrap_or_else(
            |error| {
                panic!("shared budget leaked across ref releases: {error}");
            },
        );
    }
}
