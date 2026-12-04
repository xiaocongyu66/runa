use std::{hint::black_box, time::Instant};

const RUNS: usize = 7;
const ITERATIONS: usize = 1_000_000;
const LIMIT: u64 = 100_000_000;
const ARENA_LIMIT: u64 = 256 * 1024 * 1024;

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn source(kind: &str) -> String {
    let setup = match kind {
        "direct" => "fn inc(x: Int) -> Int { return x + 1 }",
        "function_value" => "fn inc(x: Int) -> Int { return x + 1 }\nlet f = inc",
        "captured" => "let offset = 1\nlet f = fn(x: Int) -> Int { return x + offset }",
        "created_per_call" => "let offset = 1",
        _ => unreachable!(),
    };
    let call = match kind {
        "direct" => "sum = sum + inc(i)",
        "function_value" | "captured" => "sum = sum + f(i)",
        "created_per_call" => "let f = fn(x: Int) -> Int { return x + offset }\nsum = sum + f(i)",
        _ => unreachable!(),
    };
    format!(
        "{setup}\nvar i = 0\nvar sum = 0\nwhile i < {ITERATIONS} {{\n{call}\ni = i + 1\n}}\nprint(sum)"
    )
}

fn main() {
    let kinds = ["direct", "function_value", "captured", "created_per_call"];
    let programs = kinds.map(|kind| runa::compile(&source(kind)).expect("compile benchmark"));
    let mut samples: [Vec<u128>; 4] = std::array::from_fn(|_| Vec::with_capacity(RUNS));
    for round in 0..RUNS {
        for offset in 0..kinds.len() {
            let index = (round + offset) % kinds.len();
            let mut output = Vec::new();
            let start = Instant::now();
            runa::run_with_limits(&programs[index], &mut output, LIMIT, 1_000_000, ARENA_LIMIT)
                .expect("execute benchmark");
            samples[index].push(start.elapsed().as_nanos());
            assert_eq!(output, b"500000500000\n");
            black_box(output);
        }
    }

    for (index, kind) in kinds.iter().enumerate() {
        println!(
            "kind={kind} iterations={ITERATIONS} median_ns={}",
            median(&mut samples[index])
        );
    }
}
