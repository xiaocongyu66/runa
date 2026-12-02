use crate::{Error, Position, Program};
use std::io::Write;

#[derive(Clone, Copy, Debug)]
pub enum Instruction {
    Int(i64),
    Bool(bool),
    Str(usize),
    Load(usize),
    Store(usize),
    Neg(Position),
    Not(Position),
    AssertBool(Position),
    Add(Position),
    AddLocalsTo(usize, usize, usize, Position),
    AddLocalImmediateTo(usize, usize, i64, Position),
    Sub(Position),
    Mul(Position),
    Div(Position),
    Mod(Position),
    Eq(Position),
    Ne(Position),
    Lt(Position),
    Le(Position),
    Gt(Position),
    Ge(Position),
    Print(Position),
    Jump(usize),
    JumpIfFalse(usize, Position),
    JumpIfFalseKeep(usize, Position),
    JumpIfTrueKeep(usize, Position),
    Call(usize, usize, Position),
    Return,
    Halt,
}
#[derive(Clone, Copy, Debug)]
enum Value {
    Int(i64),
    Bool(bool),
    Str(usize),
}
fn err(p: Position, m: &str) -> Error {
    Error::at(crate::ErrorKind::Runtime, p, m)
}
fn resource_err(p: Position, m: &str) -> Error {
    Error::at(crate::ErrorKind::Resource, p, m)
}
fn host_io_err(p: Position, m: &str) -> Error {
    Error::at(crate::ErrorKind::HostIo, p, m)
}

/// Maximum number of nested user-function calls at once.
const MAX_CALL_DEPTH: usize = 1024;
pub(crate) const DEFAULT_VALUE_SLOT_LIMIT: usize = 1_000_000;

struct Frame {
    return_ip: usize,
    base: usize,
    locals_len: usize,
}

pub fn run<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
) -> Result<(), Error> {
    run_with_value_slot_limit(program, output, instruction_limit, DEFAULT_VALUE_SLOT_LIMIT)
}

pub fn run_with_value_slot_limit<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
) -> Result<(), Error> {
    run_impl(program, output, instruction_limit, value_slot_limit)
}

pub(crate) fn instruction_position(instruction: Instruction) -> Position {
    match instruction {
        Instruction::Neg(p)
        | Instruction::Not(p)
        | Instruction::AssertBool(p)
        | Instruction::Add(p)
        | Instruction::AddLocalsTo(_, _, _, p)
        | Instruction::AddLocalImmediateTo(_, _, _, p)
        | Instruction::Sub(p)
        | Instruction::Mul(p)
        | Instruction::Div(p)
        | Instruction::Mod(p)
        | Instruction::Eq(p)
        | Instruction::Ne(p)
        | Instruction::Lt(p)
        | Instruction::Le(p)
        | Instruction::Gt(p)
        | Instruction::Ge(p)
        | Instruction::Call(_, _, p)
        | Instruction::Print(p)
        | Instruction::JumpIfFalse(_, p)
        | Instruction::JumpIfFalseKeep(_, p)
        | Instruction::JumpIfTrueKeep(_, p) => p,
        _ => Position { line: 1, column: 1 },
    }
}

pub(crate) fn verify_op(instruction: &Instruction) -> crate::bytecode_verify::Op {
    use crate::bytecode_verify::Op;
    match *instruction {
        Instruction::Int(_) | Instruction::Bool(_) | Instruction::Str(_) => match *instruction {
            Instruction::Str(index) => Op::Constant(index),
            _ => Op::Plain { pops: 0, pushes: 1 },
        },
        Instruction::Load(index) => Op::Local(index),
        Instruction::Store(index) => Op::Store(index),
        Instruction::AddLocalsTo(dst, a, b, _) => Op::FusedLocals { dst, a, b },
        Instruction::AddLocalImmediateTo(dst, src, _, _) => Op::FusedImmediate { dst, src },
        Instruction::Jump(target) => Op::Jump(target),
        Instruction::JumpIfFalse(target, _) => Op::BranchBool(target),
        Instruction::JumpIfFalseKeep(target, _) | Instruction::JumpIfTrueKeep(target, _) => {
            Op::BranchKeep(target)
        }
        Instruction::Call(function, argc, _) => Op::Call { function, argc },
        Instruction::Return => Op::Return,
        Instruction::Halt => Op::Halt,
        Instruction::Neg(_) | Instruction::Not(_) => Op::Plain { pops: 1, pushes: 1 },
        Instruction::AssertBool(_) => Op::Peek,
        Instruction::Print(_) => Op::Plain { pops: 1, pushes: 0 },
        Instruction::Add(_)
        | Instruction::Sub(_)
        | Instruction::Mul(_)
        | Instruction::Div(_)
        | Instruction::Mod(_)
        | Instruction::Eq(_)
        | Instruction::Ne(_)
        | Instruction::Lt(_)
        | Instruction::Le(_)
        | Instruction::Gt(_)
        | Instruction::Ge(_) => Op::Plain { pops: 2, pushes: 1 },
    }
}

fn run_impl<W: Write>(
    program: &Program,
    output: &mut W,
    instruction_limit: u64,
    value_slot_limit: usize,
) -> Result<(), Error> {
    let mut stack: Vec<Value> = Vec::new();
    let initial_slots = program.locals;
    if initial_slots > value_slot_limit {
        return Err(resource_err(
            Position { line: 1, column: 1 },
            "VM value slot limit exceeded",
        ));
    }
    let mut locals = vec![Value::Int(0); initial_slots];
    let mut frames: Vec<Frame> = Vec::new();
    let mut base = 0usize;
    let mut ip = 0usize;
    let mut steps = 0u64;
    loop {
        let ins = program.code[ip];
        let position = instruction_position(ins);
        if steps >= instruction_limit {
            return Err(resource_err(position, "instruction limit exceeded"));
        }
        steps += 1;
        ip += 1;
        match ins {
            Instruction::Call(function, argc, p) => {
                let info = &program.functions[function];
                if frames.len() >= MAX_CALL_DEPTH {
                    return Err(Error::at(
                        crate::ErrorKind::Resource,
                        p,
                        "call stack limit exceeded",
                    ));
                }
                let new_base = locals.len();
                let new_locals_len = new_base
                    .checked_add(info.locals)
                    .ok_or_else(|| resource_err(p, "VM value slot limit exceeded"))?;
                let after_argument_transfer = stack
                    .len()
                    .checked_sub(argc)
                    .ok_or_else(|| err(p, "verified call argument stack underflow"))?;
                let total_slots = new_locals_len
                    .checked_add(after_argument_transfer)
                    .ok_or_else(|| resource_err(p, "VM value slot limit exceeded"))?;
                if total_slots > value_slot_limit {
                    return Err(resource_err(p, "VM value slot limit exceeded"));
                }
                locals.resize(new_locals_len, Value::Int(0));
                for slot in (0..argc).rev() {
                    let value = stack.pop().unwrap();
                    locals[new_base + slot] = value;
                }
                frames.push(Frame {
                    return_ip: ip,
                    base,
                    locals_len: new_base,
                });
                base = new_base;
                ip = info.entry;
            }
            Instruction::Return => {
                let Some(frame) = frames.pop() else {
                    return Err(err(
                        Position { line: 1, column: 1 },
                        "return outside a function",
                    ));
                };
                let value = stack.pop().unwrap();
                locals.truncate(frame.locals_len);
                base = frame.base;
                push_value(&mut stack, locals.len(), value_slot_limit, value, position)?;
                ip = frame.return_ip;
            }
            Instruction::Halt => return Ok(()),
            Instruction::Int(n) => push_value(
                &mut stack,
                locals.len(),
                value_slot_limit,
                Value::Int(n),
                position,
            )?,
            Instruction::Bool(b) => push_value(
                &mut stack,
                locals.len(),
                value_slot_limit,
                Value::Bool(b),
                position,
            )?,
            Instruction::Str(i) => push_value(
                &mut stack,
                locals.len(),
                value_slot_limit,
                Value::Str(i),
                position,
            )?,
            Instruction::Load(i) => push_value(
                &mut stack,
                locals.len(),
                value_slot_limit,
                locals[base + i],
                position,
            )?,
            Instruction::AddLocalsTo(dst, a, b, p) => {
                let a = locals[base + a];
                let b = locals[base + b];
                let value = add_values(a, b, p)?;
                locals[base + dst] = value;
            }
            Instruction::AddLocalImmediateTo(dst, src, immediate, p) => {
                let a = locals[base + src];
                let b = Value::Int(immediate);
                let value = add_values(a, b, p)?;
                locals[base + dst] = value;
            }
            Instruction::Store(i) => locals[base + i] = stack.pop().unwrap(),
            Instruction::Print(p) => {
                let v = stack.pop().unwrap();
                match v {
                    Value::Int(n) => writeln!(output, "{n}"),
                    Value::Bool(b) => writeln!(output, "{b}"),
                    Value::Str(i) => writeln!(output, "{}", program.constants[i]),
                }
                .map_err(|e| host_io_err(p, &format!("output error: {e}")))?;
            }
            Instruction::Jump(to) => ip = to,
            Instruction::JumpIfFalseKeep(to, p) => match stack.last() {
                Some(Value::Bool(false)) => ip = to,
                Some(Value::Bool(true)) => {
                    stack.pop();
                }
                _ => {
                    return Err(err(p, "logical operand must be boolean"));
                }
            },
            Instruction::JumpIfTrueKeep(to, p) => match stack.last() {
                Some(Value::Bool(true)) => ip = to,
                Some(Value::Bool(false)) => {
                    stack.pop();
                }
                _ => {
                    return Err(err(p, "logical operand must be boolean"));
                }
            },
            Instruction::JumpIfFalse(to, p) => match stack.pop().unwrap() {
                Value::Bool(false) => ip = to,
                Value::Bool(true) => {}
                _ => return Err(err(p, "branch condition must be boolean")),
            },
            Instruction::Not(p) => match stack.pop().unwrap() {
                Value::Bool(b) => push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Bool(!b),
                    p,
                )?,
                _ => return Err(err(p, "logical not requires a boolean")),
            },
            Instruction::AssertBool(p) => {
                if !matches!(stack.last(), Some(Value::Bool(_))) {
                    return Err(err(p, "logical operands must be boolean"));
                }
            }
            Instruction::Neg(p) => {
                let a = pop_int(&mut stack, p)?;
                push_value(
                    &mut stack,
                    locals.len(),
                    value_slot_limit,
                    Value::Int(a.checked_neg().ok_or_else(|| err(p, "integer overflow"))?),
                    p,
                )?;
            }
            op => {
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                let p = match op {
                    Instruction::Add(p)
                    | Instruction::Sub(p)
                    | Instruction::Mul(p)
                    | Instruction::Div(p)
                    | Instruction::Mod(p)
                    | Instruction::Eq(p)
                    | Instruction::Ne(p)
                    | Instruction::Lt(p)
                    | Instruction::Le(p)
                    | Instruction::Gt(p)
                    | Instruction::Ge(p)
                    | Instruction::AddLocalsTo(_, _, _, p)
                    | Instruction::AddLocalImmediateTo(_, _, _, p) => p,
                    _ => unreachable!(),
                };
                let result = match op {
                    Instruction::Eq(_) => Value::Bool(values_equal(a, b, &program.constants)),
                    Instruction::Ne(_) => Value::Bool(!values_equal(a, b, &program.constants)),
                    Instruction::Add(_) if matches!((&a, &b), (Value::Str(_), Value::Str(_))) => {
                        return Err(err(p, "string concatenation is not supported yet"));
                    }
                    Instruction::Add(_) => add_values(a, b, p)?,
                    Instruction::Sub(_) => Value::Int(int_bin(a, b, p, |x, y| x.checked_sub(y))?),
                    Instruction::Mul(_) => Value::Int(int_bin(a, b, p, |x, y| x.checked_mul(y))?),
                    Instruction::Div(_) => {
                        let (x, y) = int_pair(a, b, p)?;
                        if y == 0 {
                            return Err(err(p, "division by zero"));
                        }
                        Value::Int(x.checked_div(y).ok_or_else(|| err(p, "integer overflow"))?)
                    }
                    Instruction::Mod(_) => {
                        let (x, y) = int_pair(a, b, p)?;
                        if y == 0 {
                            return Err(err(p, "division by zero"));
                        }
                        Value::Int(x.checked_rem(y).ok_or_else(|| err(p, "integer overflow"))?)
                    }
                    Instruction::Lt(_)
                    | Instruction::Le(_)
                    | Instruction::Gt(_)
                    | Instruction::Ge(_) => {
                        let (x, y) = int_pair(a, b, p)?;
                        Value::Bool(match op {
                            Instruction::Lt(_) => x < y,
                            Instruction::Le(_) => x <= y,
                            Instruction::Gt(_) => x > y,
                            _ => x >= y,
                        })
                    }
                    _ => unreachable!(),
                };
                push_value(&mut stack, locals.len(), value_slot_limit, result, p)?;
            }
        }
    }
}
fn push_value(
    stack: &mut Vec<Value>,
    locals_len: usize,
    value_slot_limit: usize,
    value: Value,
    position: Position,
) -> Result<(), Error> {
    let total_slots = stack
        .len()
        .checked_add(locals_len)
        .and_then(|slots| slots.checked_add(1))
        .ok_or_else(|| resource_err(position, "VM value slot limit exceeded"))?;
    if total_slots > value_slot_limit {
        return Err(resource_err(position, "VM value slot limit exceeded"));
    }
    stack.push(value);
    Ok(())
}

fn pop_int(stack: &mut Vec<Value>, p: Position) -> Result<i64, Error> {
    match stack.pop().unwrap() {
        Value::Int(n) => Ok(n),
        _ => Err(err(p, "expected integer")),
    }
}
fn int_pair(a: Value, b: Value, p: Position) -> Result<(i64, i64), Error> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok((x, y)),
        _ => Err(err(p, "arithmetic and comparison require integers")),
    }
}
fn values_equal(a: Value, b: Value, constants: &[String]) -> bool {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Str(a), Value::Str(b)) => constants[a] == constants[b],
        _ => false,
    }
}
fn add_values(a: Value, b: Value, p: Position) -> Result<Value, Error> {
    match (a, b) {
        (Value::Str(_), Value::Str(_)) => Err(err(p, "string concatenation is not supported yet")),
        (Value::Int(a), Value::Int(b)) => Ok(Value::Int(
            a.checked_add(b).ok_or_else(|| err(p, "integer overflow"))?,
        )),
        _ => Err(err(p, "arithmetic requires integers")),
    }
}
fn int_bin(
    a: Value,
    b: Value,
    p: Position,
    f: impl FnOnce(i64, i64) -> Option<i64>,
) -> Result<i64, Error> {
    let (x, y) = int_pair(a, b, p)?;
    f(x, y).ok_or_else(|| err(p, "integer overflow"))
}
