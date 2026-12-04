#![no_main]

use libfuzzer_sys::fuzz_target;
use runa::{Program, run_with_limits};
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

fuzz_target!(|data: &[u8]| {
    if let Ok(program) = Program::from_bytes(data) {
        let mut output = DiscardOutput;
        let _ = run_with_limits(&program, &mut output, 10_000, 10_000, 1024 * 1024);
    }
});
