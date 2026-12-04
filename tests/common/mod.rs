use runa::{compile, run};

pub(super) fn execute(source: &str) -> Result<String, runa::Error> {
    let program = compile(source)?;
    let mut output = Vec::new();
    run(&program, &mut output, 100_000)?;
    Ok(String::from_utf8(output).expect("language output is UTF-8"))
}

pub(super) struct FailingWriter;
impl std::io::Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("boom"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
