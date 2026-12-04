use std::{hint::black_box, time::Instant};

const RUNS: usize = 7;
const COPIED_ELEMENTS: usize = 1_000_000;
const LIMIT: u64 = 100_000_000;
const ARENA_LIMIT: u64 = 256 * 1024 * 1024;

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn source(size: usize, copy: bool, iterations: usize) -> String {
    let last = size - 1;
    if copy {
        let elements = (0..size)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "fn consume(input: [Int]) -> Int {{ return {last} }}\nvar values = [{elements}]\nvar i = 0\nvar sum = 0\nwhile i < {iterations} {{\n sum = sum + consume(values)\n i = i + 1\n}}\nprint(sum)"
        )
    } else {
        format!(
            "fn consume(input: Int) -> Int {{ return input }}\nvar value = {last}\nvar i = 0\nvar sum = 0\nwhile i < {iterations} {{\n sum = sum + consume(value)\n i = i + 1\n}}\nprint(sum)"
        )
    }
}

fn main() {
    for size in [8, 64, 512, 4096] {
        let iterations = COPIED_ELEMENTS / size;
        let programs = [
            runa::compile(&source(size, false, iterations)).expect("compile scalar"),
            runa::compile(&source(size, true, iterations)).expect("compile copy"),
        ];
        let expected = ((size - 1) * iterations).to_string();
        let mut samples: [Vec<u128>; 2] = [Vec::with_capacity(RUNS), Vec::with_capacity(RUNS)];
        for round in 0..RUNS {
            for index in [round % 2, 1 - round % 2] {
                let mut output = Vec::new();
                let start = Instant::now();
                runa::run_with_limits(&programs[index], &mut output, LIMIT, 1_000_000, ARENA_LIMIT)
                    .expect("execute benchmark");
                samples[index].push(start.elapsed().as_nanos());
                assert_eq!(output, format!("{expected}\n").as_bytes());
                black_box(output);
            }
        }
        let scalar = median(&mut samples[0]);
        let copy = median(&mut samples[1]);

        let scalar_once = runa::compile(&source(size, false, 1)).unwrap();
        let copy_once = runa::compile(&source(size, true, 1)).unwrap();
        let one_array_quota = 16 + size as u64 * 16;
        let scalar_zero_arena =
            runa::run_with_limits(&scalar_once, &mut Vec::new(), LIMIT, 1_000_000, 0).is_ok();
        let copy_one_array = runa::run_with_limits(
            &copy_once,
            &mut Vec::new(),
            LIMIT,
            1_000_000,
            one_array_quota,
        )
        .is_ok();
        let copy_two_arrays = runa::run_with_limits(
            &copy_once,
            &mut Vec::new(),
            LIMIT,
            1_000_000,
            one_array_quota * 2,
        )
        .is_ok();
        assert!(scalar_zero_arena);
        assert!(!copy_one_array);
        assert!(copy_two_arrays);
        println!(
            "size={size} iterations={iterations} scalar_median_ns={scalar} copy_median_ns={copy} copy_over_scalar={:.2} scalar_zero_arena={scalar_zero_arena} copy_one_array={copy_one_array} copy_two_arrays={copy_two_arrays}",
            copy as f64 / scalar as f64
        );
    }
}
