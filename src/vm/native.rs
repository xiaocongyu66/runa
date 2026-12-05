use super::aggregate::clone_value;
use super::value::{StringPool, Value, arena_err, err, resource_err, string_text};
use crate::arena::Arena;
use crate::semantic::{TypeDesc, TypeId};
use crate::{Error, Position, Program};

/// One reachable native function, reached by a stable id from `NativeCall`.
///
/// The id numbering is the wire contract: a `.ruac` file carries the id, so an
/// existing id must never change meaning. Append at the end for a new native.
pub(crate) mod native_id {
    pub const LENGTH: usize = 0;
    pub const SLICE: usize = 1;
    pub const JOIN: usize = 2;
    pub const SPLIT: usize = 3;
    pub const CONCAT: usize = 4;
    pub const TO_STR: usize = 5;
}

/// Parameter and result types for each native id.
///
/// The verifier reads this to type-check `NativeCall` with the same precision a
/// dedicated opcode would give, and adding a native is appending one row rather
/// than bumping the bytecode format.
///
/// For `NativeParam::ResultOfOperand(0)` the result type comes from the call's
/// own `type_id` and must be structurally consistent with that operand, which is
/// how natives like `slice` return the element type of whatever they were given.
pub(crate) fn native_signature(native_id: usize) -> Option<(Vec<NativeParam>, NativeResult)> {
    let int = TypeId(0);
    let bool = TypeId(1);
    let string = TypeId(2);
    let signature = match native_id {
        native_id::LENGTH => (
            vec![NativeParam::AnyOf(vec![
                NativeParam::Exact(string),
                NativeParam::AnyArray,
            ])],
            NativeResult::Fixed(int),
        ),
        native_id::SLICE => (
            vec![
                NativeParam::AnyOf(vec![NativeParam::Exact(string), NativeParam::AnyArray]),
                NativeParam::Exact(int),
                NativeParam::Exact(int),
            ],
            NativeResult::Operand(0),
        ),
        native_id::JOIN => (
            vec![
                NativeParam::Shape(TypeDesc::Array(string)),
                NativeParam::Exact(string),
            ],
            NativeResult::Fixed(string),
        ),
        native_id::SPLIT => (
            vec![NativeParam::Exact(string), NativeParam::Exact(string)],
            // The caller names the [String] it wants back, and must actually
            // name an array of String.
            NativeResult::CallTypeShape(TypeDesc::Array(string)),
        ),
        native_id::CONCAT => (
            vec![NativeParam::Exact(string), NativeParam::Exact(string)],
            NativeResult::Fixed(string),
        ),
        native_id::TO_STR => (
            vec![NativeParam::AnyOf(vec![
                NativeParam::Exact(int),
                NativeParam::Exact(bool),
            ])],
            NativeResult::Fixed(string),
        ),
        _ => return None,
    };
    Some((signature.0, signature.1))
}

/// How a native's result type is determined.
pub(crate) enum NativeResult {
    /// Always this type id.
    Fixed(TypeId),
    /// Result is whatever type the operand at this index already has.
    Operand(usize),
    /// The caller names it, but it must match this shape.
    CallTypeShape(TypeDesc),
}

/// How one parameter position accepts a static type.
pub(crate) enum NativeParam {
    /// The operand must be exactly this type id.
    Exact(TypeId),
    /// A concrete shape, such as `[String]`, that must match the operand's own
    /// structural description.
    Shape(TypeDesc),
    /// An array of any element type.
    AnyArray,
    /// Any one of these types.
    AnyOf(Vec<NativeParam>),
}

impl NativeParam {
    /// Whether the operand's static type satisfies this parameter.
    pub(crate) fn accepts(&self, operand: crate::semantic::TypeId, types: &[TypeDesc]) -> bool {
        match self {
            Self::Exact(ty) => operand == *ty,
            Self::Shape(desc) => types.get(operand.0 as usize) == Some(desc),
            Self::AnyArray => {
                matches!(types.get(operand.0 as usize), Some(TypeDesc::Array(_)))
            }
            Self::AnyOf(allowed) => allowed.iter().any(|entry| entry.accepts(operand, types)),
        }
    }
}

fn make_array(
    type_id: crate::semantic::TypeId,
    values: Vec<Value>,
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<Value, Error> {
    let mut stage = arena
        .preflight(&[values.len()])
        .map_err(|e| arena_err(position, e))?;
    Arena::stage_object(&mut stage, values).map_err(|e| arena_err(position, e))?;
    let handle = arena.commit(stage).map_err(|e| arena_err(position, e))?[0];
    Ok(Value::Obj { handle, type_id })
}

fn normalize_slice_index(index: i64, len: usize, position: Position) -> Result<usize, Error> {
    let len =
        i64::try_from(len).map_err(|_| resource_err(position, "slice length exceeds Int range"))?;
    let index = if index < 0 {
        len.checked_add(index)
            .ok_or_else(|| err(position, "slice index out of bounds"))?
    } else {
        index
    };
    if index < 0 || index > len {
        return Err(err(position, "slice index out of bounds"));
    }
    usize::try_from(index).map_err(|_| err(position, "slice index out of bounds"))
}

pub(super) fn native_length(
    value: Value,
    program: &Program,
    arena: &Arena<Value>,
    strings: &StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let len = match value {
        Value::Str(index) => strings
            .with_string(index, |text| text.chars().count())
            .ok_or_else(|| err(position, "string index out of bounds"))?,
        Value::Obj { handle, type_id } => {
            if !matches!(
                program.types.get(type_id.0 as usize),
                Some(crate::semantic::TypeDesc::Array(_))
            ) {
                return Err(err(position, "native length requires String or Array"));
            }
            arena
                .get(handle)
                .ok_or_else(|| err(position, "invalid object handle"))?
                .len()
        }
        _ => return Err(err(position, "native length requires String or Array")),
    };
    let len = i64::try_from(len).map_err(|_| resource_err(position, "length exceeds Int range"))?;
    Ok(Value::Int(len))
}

pub(super) fn native_slice(
    value: Value,
    range: (i64, i64),
    type_id: usize,
    program: &Program,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let (start, end) = range;
    let result_type = crate::semantic::TypeId(
        u32::try_from(type_id).map_err(|_| err(position, "native slice type id out of bounds"))?,
    );
    match value {
        Value::Str(index) => {
            if result_type != crate::semantic::TypeId(2) {
                return Err(err(position, "native slice type mismatch"));
            }
            let text = string_text(Value::Str(index), strings, position)?;
            let len = text.chars().count();
            let start = normalize_slice_index(start, len, position)?;
            let end = normalize_slice_index(end, len, position)?;
            if start > end {
                return Err(err(position, "slice start exceeds end"));
            }
            let sliced = text
                .chars()
                .skip(start)
                .take(end - start)
                .collect::<String>();
            let index = strings.push(sliced, position)?;
            Ok(Value::Str(index))
        }
        Value::Obj {
            handle,
            type_id: source_type,
        } => {
            if result_type != source_type
                || !matches!(
                    program.types.get(type_id),
                    Some(crate::semantic::TypeDesc::Array(_))
                )
            {
                return Err(err(position, "native slice type mismatch"));
            }
            let source = arena
                .get(handle)
                .ok_or_else(|| err(position, "invalid object handle"))?;
            let start = normalize_slice_index(start, source.len(), position)?;
            let end = normalize_slice_index(end, source.len(), position)?;
            if start > end {
                return Err(err(position, "slice start exceeds end"));
            }
            let mut children = Vec::new();
            children
                .try_reserve(end - start)
                .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
            children.extend_from_slice(&source[start..end]);
            let mut values = Vec::new();
            values
                .try_reserve(end - start)
                .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
            for child in children {
                values.push(clone_value(child, arena, strings, position)?);
            }
            make_array(result_type, values, arena, position)
        }
        _ => Err(err(position, "native slice requires String or Array")),
    }
}

pub(super) fn native_join(
    values: Value,
    separator: Value,
    program: &Program,
    arena: &Arena<Value>,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let Value::Obj { handle, type_id } = values else {
        return Err(err(position, "native join requires [String]"));
    };
    if !matches!(
        program.types.get(type_id.0 as usize),
        Some(crate::semantic::TypeDesc::Array(element)) if *element == crate::semantic::TypeId(2)
    ) {
        return Err(err(position, "native join requires [String]"));
    }
    let fields = arena
        .get(handle)
        .ok_or_else(|| err(position, "invalid object handle"))?;
    let separator = string_text(separator, strings, position)?;
    let mut total = 0usize;
    for (index, value) in fields.iter().enumerate() {
        let text = string_text(*value, strings, position)?;
        total = total
            .checked_add(text.len())
            .ok_or_else(|| resource_err(position, "joined string size overflow"))?;
        if index + 1 < fields.len() {
            total = total
                .checked_add(separator.len())
                .ok_or_else(|| resource_err(position, "joined string size overflow"))?;
        }
    }
    let mut joined = String::new();
    joined
        .try_reserve(total)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    for (index, value) in fields.iter().enumerate() {
        if index > 0 {
            joined.push_str(separator.as_ref());
        }
        joined.push_str(string_text(*value, strings, position)?.as_ref());
    }
    let index = strings.push(joined, position)?;
    Ok(Value::Str(index))
}

pub(super) fn native_split(
    value: Value,
    separator: Value,
    type_id: usize,
    program: &Program,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let result_type = crate::semantic::TypeId(
        u32::try_from(type_id).map_err(|_| err(position, "native split type id out of bounds"))?,
    );
    if !matches!(
        program.types.get(type_id),
        Some(crate::semantic::TypeDesc::Array(element)) if *element == crate::semantic::TypeId(2)
    ) {
        return Err(err(position, "native split result must be [String]"));
    }
    let text = string_text(value, strings, position)?.into_owned();
    let separator = string_text(separator, strings, position)?.into_owned();
    if separator.is_empty() {
        return Err(err(position, "split separator must not be empty"));
    }
    let mut values = Vec::new();
    for part in text.split(&separator) {
        let index = strings.push(part.to_string(), position)?;
        values
            .try_reserve(1)
            .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
        values.push(Value::Str(index));
    }
    make_array(result_type, values, arena, position)
}

pub(super) fn native_concat(
    left: Value,
    right: Value,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let left = string_text(left, strings, position)?.into_owned();
    let right = string_text(right, strings, position)?.into_owned();
    let mut joined = String::with_capacity(
        left.len()
            .checked_add(right.len())
            .ok_or_else(|| resource_err(position, "string concatenation length overflow"))?,
    );
    joined.push_str(&left);
    joined.push_str(&right);
    let index = strings.push(joined, position)?;
    Ok(Value::Str(index))
}

pub(super) fn native_to_str(
    value: Value,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let text = match value {
        Value::Int(v) => v.to_string(),
        Value::Bool(v) => v.to_string(),
        _ => return Err(err(position, "to_string requires Int or Bool")),
    };
    let index = strings.push(text, position)?;
    Ok(Value::Str(index))
}

/// Runs the native the verifier typed for this call site.
///
/// The verifier already proved the operand types against `native_signature`, so
/// the only thing left is to hand the operands to the right implementation in
/// the order the signature lists them.
pub(super) fn call_native(
    native_id: usize,
    args: &[Value],
    type_id: usize,
    program: &Program,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let arity_error = || err(position, "native argument count mismatch");
    match native_id {
        native_id::LENGTH => {
            let [value] = args else {
                return Err(arity_error());
            };
            native_length(*value, program, arena, strings, position)
        }
        native_id::SLICE => {
            let [value, start, end] = args else {
                return Err(arity_error());
            };
            native_slice(
                *value,
                (
                    int_argument(*start, position)?,
                    int_argument(*end, position)?,
                ),
                type_id,
                program,
                arena,
                strings,
                position,
            )
        }
        native_id::JOIN => {
            let [values, separator] = args else {
                return Err(arity_error());
            };
            native_join(*values, *separator, program, arena, strings, position)
        }
        native_id::SPLIT => {
            let [value, separator] = args else {
                return Err(arity_error());
            };
            native_split(
                *value, *separator, type_id, program, arena, strings, position,
            )
        }
        native_id::CONCAT => {
            let [left, right] = args else {
                return Err(arity_error());
            };
            native_concat(*left, *right, strings, position)
        }
        native_id::TO_STR => {
            let [value] = args else {
                return Err(arity_error());
            };
            native_to_str(*value, strings, position)
        }
        _ => Err(err(position, "unknown native function id")),
    }
}

fn int_argument(value: Value, position: Position) -> Result<i64, Error> {
    match value {
        Value::Int(n) => Ok(n),
        _ => Err(err(position, "native expects an integer argument")),
    }
}
