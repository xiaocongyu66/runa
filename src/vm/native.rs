use super::aggregate::clone_value;
use super::value::{StringPool, Value, arena_err, err, resource_err, string_text};
use crate::arena::Arena;
use crate::{Error, Position, Program};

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
