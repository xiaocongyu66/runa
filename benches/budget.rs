use std::{hint::black_box, time::Instant};

const RUNS: usize = 5;
const ITERATIONS: usize = 100_000;

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn main() {
    let program = runa::compile(&format!(
        "var i = 0\nwhile i < {ITERATIONS} {{\n i = i + 1\n}}"
    ))
    .expect("compile budget benchmark");
    for batch in [1, 64, 4096] {
        let mut samples = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let mut budget = runa::Budget::embedded();
            budget.instructions = runa::BudgetPool {
                soft: 10_000_000,
                hard: 10_000_000,
            };
            budget.instruction_batch = batch;
            let mut output = Vec::new();
            let start = Instant::now();
            let report = runa::run_with_budget(&program, &mut output, &budget, &mut |_| true)
                .expect("execute budget benchmark");
            samples.push(start.elapsed().as_nanos());
            assert!(report.instructions_executed > 0);
            black_box(output);
        }
        println!(
            "batch={batch} iterations={ITERATIONS} median_ns={}",
            median(&mut samples)
        );
    }
}
