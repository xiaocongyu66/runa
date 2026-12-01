use std::{hint::black_box, time::Instant};

const RUNS: usize = 11;
const LIMIT: u64 = 100_000_000;
const SOURCE: &str = include_str!("loop.rua");

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn main() {
    let unfused_source = SOURCE
        .replace("var ", "let ")
        .replace("let i", "var i")
        .replace("let sum", "var sum");
    let programs = [
        runa::compile_with_fusion(&unfused_source, false).expect("compile unfused"),
        runa::compile_with_fusion(SOURCE, true).expect("compile fused"),
    ];
    let mut samples: [Vec<u128>; 2] = [Vec::with_capacity(RUNS), Vec::with_capacity(RUNS)];
    for round in 0..RUNS {
        for index in [round % 2, 1 - round % 2] {
            let mut output = Vec::new();
            let start = Instant::now();
            runa::run(&programs[index], &mut output, LIMIT).expect("execute benchmark");
            samples[index].push(start.elapsed().as_nanos());
            assert_eq!(output, b"499999500000\n");
            black_box(output);
        }
    }
    println!(
        "fused=false iterations=1000000 vm_median_ns={}",
        median(&mut samples[0])
    );
    println!(
        "fused=true iterations=1000000 vm_median_ns={}",
        median(&mut samples[1])
    );
}
