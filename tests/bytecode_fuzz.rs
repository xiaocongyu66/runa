use runa::{Program, compile, compile_legacy, run_with_limits};
use std::io::{self, Write};

struct DiscardOutput;

impl Write for DiscardOutput {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn decode_verify_run_deterministic_fuzz_smoke() {
    let v1 = compile_legacy("print(true)").unwrap().to_bytes().unwrap();
    let v2 = compile_legacy(
        "type Point = { x: Int, ys: [String] }\nvar p = Point { x: 1, ys: [\"a\", \"b\"] }\np.ys[0] = join([\"c\", \"d\"], \",\")\nprint(length(slice(\"hé🙂\", 0, 2)))\nprint(p)",
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let v3 = compile_legacy(
        "fn main() -> Result<Int, String> {\nlet value: Result<Int, String> = Ok(2)\nmatch value {\nOk(number) { return Ok(number + 1) }\nErr(message) { return Err(message) }\n}\n}",
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let v4 = compile_legacy(
        "type Wide = { a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int, i: Int, j: Int, k: Int, l: Int, m: Int, n: Int, o: Int, p: Int, q: Int }\nvar value = Wide { a: 0, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, h: 7, i: 8, j: 9, k: 10, l: 11, m: 12, n: 13, o: 14, p: 15, q: 16 }\nvalue.q = 99\nprint(value.q)",
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let v5 = compile_legacy(
        "var r = ref(1)\nvar weak = r.downgrade()\nprint(r.set(2))\nmatch weak.upgrade() {\nSome(strong) { print(strong.get()) }\nNone { print(0) }\n}\ndrop(r)\nmatch weak.upgrade() {\nSome(strong) { print(strong.get()) }\nNone { print(1) }\n}",
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let v6 = compile_legacy(
        "let own source = [1, 2, 3]\nlet own copied = source.clone()\nprint(copied[1])\nlet shared = ref(source)\nmatch shared.get() {\nOk(values) { print(values[2]) }\nErr(message) { print(message) }\n}",
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let v7 = compile_legacy(
        "var offset = 2\nlet add = fn(x: Int) -> Int { return x + offset }\nprint(add(3))\nvar r = ref(1)\nlet read = fn() -> Result<Int, String> { return r.get() }\nr.set(7)\nmatch read() {\nOk(value) { print(value) }\nErr(message) { print(message) }\n}\nlet own values = [4]\nlet own first = fn() -> Int { return values[0] }\nprint(first())",
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let v8 = compile("var i = 0\nwhile i < 3 {\nlet value = [i]\nprint(value[0])\ni = i + 1\n}")
        .unwrap()
        .to_bytes()
        .unwrap();
    let seeds = [v1, v2, v3, v4, v5, v6, v7, v8];
    let mut state = 0x9e37_79b9_7f4a_7c15;
    let iterations: usize = if cfg!(miri) { 1_000 } else { 20_000 };

    for iteration in 0..iterations {
        let mut bytes = if iteration.is_multiple_of(2) {
            seeds[iteration % seeds.len()].clone()
        } else {
            let len = (next(&mut state) % 257) as usize;
            (0..len).map(|_| (next(&mut state) & 0xff) as u8).collect()
        };
        let mutations = (next(&mut state) % 9) as usize;
        for _ in 0..mutations {
            if bytes.is_empty() {
                let len = (next(&mut state) % 65) as usize;
                bytes = (0..len).map(|_| (next(&mut state) & 0xff) as u8).collect();
            } else {
                let index = (next(&mut state) as usize) % bytes.len();
                let mask = ((next(&mut state) % 255) + 1) as u8;
                bytes[index] ^= mask;
            }
        }
        if !bytes.is_empty() && next(&mut state).is_multiple_of(5) {
            let len = (next(&mut state) as usize) % (bytes.len() + 1);
            bytes.truncate(len);
        }

        if let Ok(program) = Program::from_bytes(&bytes) {
            let mut output = DiscardOutput;
            let _ = run_with_limits(&program, &mut output, 10_000, 10_000, 1024 * 1024);
        }
    }
}
