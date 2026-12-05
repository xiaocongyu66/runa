use super::super::value::{StringPool, Value, err, resource_err, string_text};
use crate::{Error, Position};

pub(super) fn check_value_slot(
    stack_len: usize,
    locals_len: usize,
    value_slot_limit: usize,
    position: Position,
) -> Result<(), Error> {
    if value_slot_limit == usize::MAX {
        return Ok(());
    }
    let total_slots = stack_len
        .checked_add(locals_len)
        .and_then(|slots| slots.checked_add(1))
        .ok_or_else(|| resource_err(position, "VM value slot limit exceeded"))?;
    if total_slots > value_slot_limit {
        return Err(resource_err(position, "VM value slot limit exceeded"));
    }
    Ok(())
}

pub(super) fn push_value(
    stack: &mut Vec<Value>,
    locals_len: usize,
    value_slot_limit: usize,
    value: Value,
    position: Position,
) -> Result<(), Error> {
    check_value_slot(stack.len(), locals_len, value_slot_limit, position)?;
    stack
        .try_reserve(1)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    stack.push(value);
    Ok(())
}

pub(super) fn pop_int(stack: &mut Vec<Value>, p: Position) -> Result<i64, Error> {
    match stack
        .pop()
        .ok_or_else(|| err(p, "verified operand stack underflow"))?
    {
        Value::Int(n) => Ok(n),
        _ => Err(err(p, "expected integer")),
    }
}

pub(super) fn int_pair(a: Value, b: Value, p: Position) -> Result<(i64, i64), Error> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok((x, y)),
        _ => Err(err(p, "arithmetic and comparison require integers")),
    }
}

pub(super) fn add_values(
    a: Value,
    b: Value,
    strings: &mut StringPool<'_>,
    p: Position,
) -> Result<Value, Error> {
    match (a, b) {
        (Value::Str(_), Value::Str(_)) => {
            let left = string_text(a, strings, p)?.into_owned();
            let right = string_text(b, strings, p)?.into_owned();
            let mut joined = String::with_capacity(
                left.len()
                    .checked_add(right.len())
                    .ok_or_else(|| resource_err(p, "string concatenation length overflow"))?,
            );
            joined.push_str(&left);
            joined.push_str(&right);
            let index = strings.push(joined, p)?;
            Ok(Value::Str(index))
        }
        (Value::Int(a), Value::Int(b)) => Ok(Value::Int(
            a.checked_add(b).ok_or_else(|| err(p, "integer overflow"))?,
        )),
        _ => Err(err(p, "arithmetic requires integers")),
    }
}

pub(super) fn int_bin(
    a: Value,
    b: Value,
    p: Position,
    f: impl FnOnce(i64, i64) -> Option<i64>,
) -> Result<i64, Error> {
    let (x, y) = int_pair(a, b, p)?;
    f(x, y).ok_or_else(|| err(p, "integer overflow"))
}
