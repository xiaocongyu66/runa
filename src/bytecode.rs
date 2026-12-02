use crate::{Error, ErrorKind, FunctionInfo, Position, Program, vm::Instruction};

const MAGIC: &[u8; 4] = b"RUAC";
const VERSION: u16 = 1;
const MAX_ITEMS: usize = 1_000_000;
const MAX_POSITION_COMPONENT: usize = 1_000_000;
const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 128 * 1024 * 1024;

fn format_error(message: &'static str) -> Error {
    Error::at(ErrorKind::Compile, Position { line: 1, column: 1 }, message)
}

struct Decoder<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Decoder<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| format_error("bytecode length overflow"))?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| format_error("truncated bytecode"))?;
        self.offset = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn usize(&mut self) -> Result<usize, Error> {
        usize::try_from(self.u64()?)
            .map_err(|_| format_error("bytecode value exceeds platform limit"))
    }

    fn position(&mut self) -> Result<Position, Error> {
        let line = self.usize()?;
        let column = self.usize()?;
        if line == 0
            || column == 0
            || line > MAX_POSITION_COMPONENT
            || column > MAX_POSITION_COMPONENT
        {
            return Err(format_error("invalid bytecode source position"));
        }
        Ok(Position { line, column })
    }

    fn count(&mut self) -> Result<usize, Error> {
        let count = self.usize()?;
        if count > MAX_ITEMS {
            return Err(format_error("bytecode item limit exceeded"));
        }
        Ok(count)
    }
}

fn put_usize(output: &mut Vec<u8>, value: usize) -> Result<(), Error> {
    let value =
        u64::try_from(value).map_err(|_| format_error("bytecode value exceeds format limit"))?;
    output.extend_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_position(output: &mut Vec<u8>, position: Position) -> Result<(), Error> {
    if position.line == 0
        || position.column == 0
        || position.line > MAX_POSITION_COMPONENT
        || position.column > MAX_POSITION_COMPONENT
    {
        return Err(format_error("invalid bytecode source position"));
    }
    put_usize(output, position.line)?;
    put_usize(output, position.column)
}

fn put_instruction(output: &mut Vec<u8>, instruction: Instruction) -> Result<(), Error> {
    macro_rules! index {
        ($value:expr) => {
            put_usize(output, $value)?
        };
    }
    macro_rules! pos {
        ($value:expr) => {
            put_position(output, $value)?
        };
    }
    match instruction {
        Instruction::Int(value) => {
            output.push(0);
            output.extend_from_slice(&value.to_le_bytes());
        }
        Instruction::Bool(value) => {
            output.extend_from_slice(&[1, u8::from(value)]);
        }
        Instruction::Str(value) => {
            output.push(2);
            index!(value);
        }
        Instruction::Load(value) => {
            output.push(3);
            index!(value);
        }
        Instruction::Store(value) => {
            output.push(4);
            index!(value);
        }
        Instruction::Neg(p) => {
            output.push(5);
            pos!(p);
        }
        Instruction::Not(p) => {
            output.push(6);
            pos!(p);
        }
        Instruction::AssertBool(p) => {
            output.push(7);
            pos!(p);
        }
        Instruction::Add(p) => {
            output.push(8);
            pos!(p);
        }
        Instruction::AddLocalsTo(a, b, c, p) => {
            output.push(9);
            index!(a);
            index!(b);
            index!(c);
            pos!(p);
        }
        Instruction::AddLocalImmediateTo(a, b, value, p) => {
            output.push(10);
            index!(a);
            index!(b);
            output.extend_from_slice(&value.to_le_bytes());
            pos!(p);
        }
        Instruction::Sub(p) => {
            output.push(11);
            pos!(p);
        }
        Instruction::Mul(p) => {
            output.push(12);
            pos!(p);
        }
        Instruction::Div(p) => {
            output.push(13);
            pos!(p);
        }
        Instruction::Mod(p) => {
            output.push(14);
            pos!(p);
        }
        Instruction::Eq(p) => {
            output.push(15);
            pos!(p);
        }
        Instruction::Ne(p) => {
            output.push(16);
            pos!(p);
        }
        Instruction::Lt(p) => {
            output.push(17);
            pos!(p);
        }
        Instruction::Le(p) => {
            output.push(18);
            pos!(p);
        }
        Instruction::Gt(p) => {
            output.push(19);
            pos!(p);
        }
        Instruction::Ge(p) => {
            output.push(20);
            pos!(p);
        }
        Instruction::Print(p) => {
            output.push(21);
            pos!(p);
        }
        Instruction::Jump(a) => {
            output.push(22);
            index!(a);
        }
        Instruction::JumpIfFalse(a, p) => {
            output.push(23);
            index!(a);
            pos!(p);
        }
        Instruction::JumpIfFalseKeep(a, p) => {
            output.push(24);
            index!(a);
            pos!(p);
        }
        Instruction::JumpIfTrueKeep(a, p) => {
            output.push(25);
            index!(a);
            pos!(p);
        }
        Instruction::Call(a, b, p) => {
            output.push(26);
            index!(a);
            index!(b);
            pos!(p);
        }
        Instruction::Return => output.push(27),
        Instruction::Halt => output.push(28),
    }
    Ok(())
}

fn read_instruction(input: &mut Decoder<'_>) -> Result<Instruction, Error> {
    macro_rules! idx {
        () => {
            input.usize()?
        };
    }
    macro_rules! pos {
        () => {
            input.position()?
        };
    }
    Ok(match input.u8()? {
        0 => Instruction::Int(i64::from_le_bytes(input.take(8)?.try_into().unwrap())),
        1 => match input.u8()? {
            0 => Instruction::Bool(false),
            1 => Instruction::Bool(true),
            _ => return Err(format_error("invalid bytecode boolean")),
        },
        2 => Instruction::Str(idx!()),
        3 => Instruction::Load(idx!()),
        4 => Instruction::Store(idx!()),
        5 => Instruction::Neg(pos!()),
        6 => Instruction::Not(pos!()),
        7 => Instruction::AssertBool(pos!()),
        8 => Instruction::Add(pos!()),
        9 => Instruction::AddLocalsTo(idx!(), idx!(), idx!(), pos!()),
        10 => Instruction::AddLocalImmediateTo(
            idx!(),
            idx!(),
            i64::from_le_bytes(input.take(8)?.try_into().unwrap()),
            pos!(),
        ),
        11 => Instruction::Sub(pos!()),
        12 => Instruction::Mul(pos!()),
        13 => Instruction::Div(pos!()),
        14 => Instruction::Mod(pos!()),
        15 => Instruction::Eq(pos!()),
        16 => Instruction::Ne(pos!()),
        17 => Instruction::Lt(pos!()),
        18 => Instruction::Le(pos!()),
        19 => Instruction::Gt(pos!()),
        20 => Instruction::Ge(pos!()),
        21 => Instruction::Print(pos!()),
        22 => Instruction::Jump(idx!()),
        23 => Instruction::JumpIfFalse(idx!(), pos!()),
        24 => Instruction::JumpIfFalseKeep(idx!(), pos!()),
        25 => Instruction::JumpIfTrueKeep(idx!(), pos!()),
        26 => Instruction::Call(idx!(), idx!(), pos!()),
        27 => Instruction::Return,
        28 => Instruction::Halt,
        _ => return Err(format_error("unknown bytecode opcode")),
    })
}

pub(crate) fn encode(program: &Program) -> Result<Vec<u8>, Error> {
    program.verify()?;
    if program.code.len() > MAX_ITEMS
        || program.constants.len() > MAX_ITEMS
        || program.functions.len() > MAX_ITEMS
    {
        return Err(format_error("bytecode item limit exceeded"));
    }
    let mut output = Vec::new();
    output.extend_from_slice(MAGIC);
    output.extend_from_slice(&VERSION.to_le_bytes());
    put_usize(&mut output, program.code.len())?;
    put_usize(&mut output, program.constants.len())?;
    put_usize(&mut output, program.locals)?;
    put_usize(&mut output, program.functions.len())?;
    for instruction in &program.code {
        put_instruction(&mut output, *instruction)?;
        if output.len() > MAX_FILE_BYTES {
            return Err(format_error("bytecode file limit exceeded"));
        }
    }
    for constant in &program.constants {
        if constant.len() > MAX_STRING_BYTES {
            return Err(format_error("bytecode string limit exceeded"));
        }
        let required = output
            .len()
            .checked_add(8)
            .and_then(|length| length.checked_add(constant.len()))
            .ok_or_else(|| format_error("bytecode length overflow"))?;
        if required > MAX_FILE_BYTES {
            return Err(format_error("bytecode file limit exceeded"));
        }
        put_usize(&mut output, constant.len())?;
        output.extend_from_slice(constant.as_bytes());
    }
    for function in &program.functions {
        if output
            .len()
            .checked_add(40)
            .is_none_or(|length| length > MAX_FILE_BYTES)
        {
            return Err(format_error("bytecode file limit exceeded"));
        }
        put_usize(&mut output, function.id)?;
        put_usize(&mut output, function.entry)?;
        put_usize(&mut output, function.end)?;
        put_usize(&mut output, function.params)?;
        put_usize(&mut output, function.locals)?;
    }
    if output.len() > MAX_FILE_BYTES {
        return Err(format_error("bytecode file limit exceeded"));
    }
    Ok(output)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Program, Error> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format_error("bytecode file limit exceeded"));
    }
    let mut input = Decoder { bytes, offset: 0 };
    if input.take(4)? != MAGIC {
        return Err(format_error("invalid bytecode magic"));
    }
    if u16::from_le_bytes(input.take(2)?.try_into().unwrap()) != VERSION {
        return Err(format_error("unsupported bytecode version"));
    }
    let code_count = input.count()?;
    let constant_count = input.count()?;
    let locals = input.count()?;
    let function_count = input.count()?;
    let minimum_payload = constant_count
        .checked_mul(8)
        .and_then(|length| length.checked_add(code_count))
        .and_then(|length| {
            function_count
                .checked_mul(40)
                .and_then(|extra| length.checked_add(extra))
        })
        .ok_or_else(|| format_error("bytecode length overflow"))?;
    if minimum_payload > bytes.len() - input.offset {
        return Err(format_error("truncated bytecode"));
    }
    let mut code = Vec::with_capacity(code_count);
    for _ in 0..code_count {
        code.push(read_instruction(&mut input)?);
    }
    let mut constants = Vec::with_capacity(constant_count);
    for _ in 0..constant_count {
        let length = input.usize()?;
        if length > MAX_STRING_BYTES {
            return Err(format_error("bytecode string limit exceeded"));
        }
        constants.push(
            std::str::from_utf8(input.take(length)?)
                .map_err(|_| format_error("invalid bytecode string encoding"))?
                .to_owned(),
        );
    }
    let mut functions = Vec::with_capacity(function_count);
    for _ in 0..function_count {
        functions.push(FunctionInfo {
            id: input.usize()?,
            entry: input.usize()?,
            end: input.usize()?,
            params: input.usize()?,
            locals: input.usize()?,
        });
    }
    if input.offset != bytes.len() {
        return Err(format_error("trailing bytecode data"));
    }
    let program = Program {
        code,
        constants,
        locals,
        functions,
    };
    program.verify()?;
    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::{MAX_POSITION_COMPONENT, put_position};
    use crate::Position;

    #[test]
    fn source_positions_are_bounded_when_encoded() {
        assert!(put_position(&mut Vec::new(), Position { line: 0, column: 1 }).is_err());
        assert!(
            put_position(
                &mut Vec::new(),
                Position {
                    line: MAX_POSITION_COMPONENT + 1,
                    column: 1
                }
            )
            .is_err()
        );
        assert!(
            put_position(
                &mut Vec::new(),
                Position {
                    line: MAX_POSITION_COMPONENT,
                    column: MAX_POSITION_COMPONENT
                }
            )
            .is_ok()
        );
    }
}
