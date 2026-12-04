use super::value::{MAX_AGGREGATE_DEPTH, StringPool, Value, arena_err, err, resource_err};
use super::{Instruction, MutationStep};
use crate::arena::{Arena, ArenaStage, Handle};
use crate::{Error, Position, Program};
use std::collections::HashMap;

pub(super) struct TypeLayout<'a> {
    pub(super) types: &'a [crate::semantic::TypeDesc],
    pub(super) records: &'a [crate::semantic::RecordLayout],
}

pub(super) struct MutationContext<'a, 's> {
    pub layout: TypeLayout<'a>,
    pub arena: &'a mut Arena<Value>,
    pub strings: &'a mut StringPool<'s>,
    pub position: Position,
}

const MAX_DEEP_EQ_MEMO_ENTRIES: usize = 1_000_000;

fn measure_value(
    value: Value,
    arena: &Arena<Value>,
    counts: &mut Vec<usize>,
    total_slots: &mut usize,
    active: &mut Vec<Handle>,
    position: Position,
    depth: usize,
) -> Result<(), Error> {
    if depth > MAX_AGGREGATE_DEPTH {
        return Err(resource_err(position, "aggregate nesting limit exceeded"));
    }
    if matches!(value, Value::Own(_)) {
        return Err(err(
            position,
            "own values cannot be embedded in an aggregate",
        ));
    }
    let Value::Obj { handle, .. } = value else {
        return Ok(());
    };
    if active.contains(&handle) {
        return Err(err(position, "cyclic arena object graph"));
    }
    let source = arena
        .get(handle)
        .ok_or_else(|| err(position, "invalid object handle"))?;
    active
        .try_reserve(1)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    active.push(handle);
    for &child in source {
        measure_value(
            child,
            arena,
            counts,
            total_slots,
            active,
            position,
            depth + 1,
        )?;
    }
    active.pop();
    counts
        .try_reserve(1)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    counts.push(source.len());
    *total_slots = total_slots
        .checked_add(source.len())
        .ok_or_else(|| resource_err(position, "aggregate slot count overflow"))?;
    arena
        .check_allocation(counts.len(), *total_slots)
        .map_err(|e| arena_err(position, e))?;
    Ok(())
}

fn plan_values(
    values: &[Value],
    arena: &Arena<Value>,
    position: Position,
) -> Result<Vec<usize>, Error> {
    let mut counts = Vec::new();
    let mut total_slots = 0usize;
    let mut active = Vec::new();
    for &value in values {
        measure_value(
            value,
            arena,
            &mut counts,
            &mut total_slots,
            &mut active,
            position,
            0,
        )?;
    }
    Ok(counts)
}

fn stage_value(
    value: Value,
    arena: &Arena<Value>,
    strings: &mut StringPool<'_>,
    objects: &mut Vec<Vec<Value>>,
    active: &mut Vec<Handle>,
    position: Position,
    depth: usize,
) -> Result<Value, Error> {
    if depth > MAX_AGGREGATE_DEPTH {
        return Err(resource_err(position, "aggregate nesting limit exceeded"));
    }
    let Value::Obj { handle, type_id } = value else {
        return match value {
            Value::Str(index) => Ok(Value::Str(strings.clone_string(index, position)?)),
            value => Ok(value),
        };
    };
    if active.contains(&handle) {
        return Err(err(position, "cyclic arena object graph"));
    }
    let source = arena
        .get(handle)
        .ok_or_else(|| err(position, "invalid object handle"))?;
    active
        .try_reserve(1)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    active.push(handle);
    let mut copy = Vec::new();
    copy.try_reserve(source.len())
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    for &child in source {
        copy.push(stage_value(
            child,
            arena,
            strings,
            objects,
            active,
            position,
            depth + 1,
        )?);
    }
    active.pop();
    let new_handle = Handle::from_index(
        u32::try_from(objects.len())
            .map_err(|_| resource_err(position, "arena handle range exhausted"))?,
    );
    objects
        .try_reserve(1)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    objects.push(copy);
    Ok(Value::Obj {
        handle: new_handle,
        type_id,
    })
}

fn stage_values(
    values: &[Value],
    arena: &Arena<Value>,
    strings: &mut StringPool<'_>,
    object_count: usize,
    position: Position,
) -> Result<(Vec<Vec<Value>>, Vec<Value>), Error> {
    let mut roots = Vec::new();
    roots
        .try_reserve(values.len())
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    let mut objects = Vec::new();
    objects
        .try_reserve(object_count)
        .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
    let mut active = Vec::new();
    for &value in values {
        roots.push(stage_value(
            value,
            arena,
            strings,
            &mut objects,
            &mut active,
            position,
            0,
        )?);
    }
    Ok((objects, roots))
}

fn remap_value(value: Value, handles: &[Handle]) -> Value {
    match value {
        Value::Obj { handle, type_id } => Value::Obj {
            handle: handles[handle.index() as usize],
            type_id,
        },
        value => value,
    }
}

fn finish_commit(
    objects: Vec<Vec<Value>>,
    roots: &mut [Value],
    mut stage: ArenaStage<Value>,
    arena: &mut Arena<Value>,
    position: Position,
) -> Result<(), Error> {
    if objects.is_empty() {
        return Ok(());
    }
    Arena::reserve_stage_objects(&mut stage, objects.len()).map_err(|e| arena_err(position, e))?;
    for object in objects {
        Arena::stage_object(&mut stage, object).map_err(|e| arena_err(position, e))?;
    }
    let handles = arena.commit(stage).map_err(|e| arena_err(position, e))?;
    for &handle in &handles {
        let object = arena
            .get_mut(handle)
            .ok_or_else(|| resource_err(position, "invalid committed object handle"))?;
        for value in object {
            *value = remap_value(*value, &handles);
        }
    }
    for root in roots {
        *root = remap_value(*root, &handles);
    }
    Ok(())
}

pub(super) fn clone_value(
    value: Value,
    arena: &mut Arena<Value>,
    strings: &mut StringPool<'_>,
    position: Position,
) -> Result<Value, Error> {
    let counts = plan_values(&[value], arena, position)?;
    let stage = arena
        .preflight(&counts)
        .map_err(|e| arena_err(position, e))?;
    let (objects, mut roots) = stage_values(&[value], arena, strings, counts.len(), position)?;
    finish_commit(objects, &mut roots, stage, arena, position)?;
    Ok(roots[0])
}

pub(super) fn decode_mutation_path(
    instruction: Instruction<()>,
    program: &Program,
    position: Position,
) -> Result<(usize, usize, Vec<MutationStep>), Error> {
    match instruction {
        Instruction::Mutate(slot, index_count, field_path, path_len, ()) => {
            if path_len == 0 || path_len > 15 || index_count > path_len {
                return Err(err(position, "invalid mutation path metadata"));
            }
            let mut path = Vec::new();
            path.try_reserve(path_len).map_err(|e| {
                resource_err(position, &format!("mutation path allocation failed: {e}"))
            })?;
            let mut consumed_indices = 0;
            for step in 0..path_len {
                let encoded = ((field_path >> (step * 4)) & 0xf) as usize;
                if encoded == 0xf {
                    path.push(MutationStep::Index);
                    consumed_indices += 1;
                } else {
                    path.push(MutationStep::Field(encoded));
                }
            }
            if consumed_indices != index_count || field_path >> (path_len * 4) != 0 {
                return Err(err(position, "mutation path metadata mismatch"));
            }
            Ok((slot, index_count, path))
        }
        Instruction::MutatePath(slot, index_count, path_id, path_len, ()) => {
            let encoded_path = program
                .mutation_paths
                .get(path_id)
                .ok_or_else(|| err(position, "mutation path id out of bounds"))?;
            if path_len == 0 || encoded_path.len() != path_len || index_count > path_len {
                return Err(err(position, "invalid extended mutation path metadata"));
            }
            let mut path = Vec::new();
            path.try_reserve(path_len).map_err(|e| {
                resource_err(position, &format!("mutation path allocation failed: {e}"))
            })?;
            let mut consumed_indices = 0;
            for &encoded in encoded_path {
                if encoded == u32::MAX {
                    path.push(MutationStep::Index);
                    consumed_indices += 1;
                } else {
                    path.push(MutationStep::Field(encoded as usize));
                }
            }
            if consumed_indices != index_count {
                return Err(err(position, "mutation path metadata mismatch"));
            }
            Ok((slot, index_count, path))
        }
        _ => Err(err(
            Position { line: 1, column: 1 },
            "invalid mutation instruction",
        )),
    }
}

pub(super) fn apply_mutation(
    root: Value,
    path: &[MutationStep],
    indices: &[usize],
    replacement: Value,
    context: MutationContext<'_, '_>,
) -> Result<Value, Error> {
    let MutationContext {
        layout,
        arena,
        strings,
        position,
    } = context;
    if path.is_empty() {
        return Err(err(position, "mutation path is empty"));
    }
    let counts = plan_values(&[root, replacement], arena, position)?;
    let stage = arena
        .preflight(&counts)
        .map_err(|e| arena_err(position, e))?;
    let (mut objects, mut roots) =
        stage_values(&[root, replacement], arena, strings, counts.len(), position)?;
    let mut current = roots[0];
    let mut indices = indices.iter();
    let mut target = None;
    for step in path {
        let Value::Obj { handle, type_id } = current else {
            return Err(err(position, "mutation projection requires aggregate"));
        };
        let index = match step {
            MutationStep::Field(field) => {
                let record_id = match layout.types.get(type_id.0 as usize) {
                    Some(crate::semantic::TypeDesc::Record(id)) => id.0 as usize,
                    _ => return Err(err(position, "field projection on non-record")),
                };
                if layout
                    .records
                    .get(record_id)
                    .is_none_or(|record| *field >= record.fields.len())
                {
                    return Err(err(position, "record field index out of bounds"));
                }
                *field
            }
            MutationStep::Index => {
                if !matches!(
                    layout.types.get(type_id.0 as usize),
                    Some(crate::semantic::TypeDesc::Array(_))
                ) {
                    return Err(err(position, "index projection on non-array"));
                }
                *indices
                    .next()
                    .ok_or_else(|| err(position, "missing mutation index"))?
            }
        };
        let fields = objects
            .get(handle.index() as usize)
            .ok_or_else(|| err(position, "invalid object handle"))?;
        let child = *fields
            .get(index)
            .ok_or_else(|| err(position, "aggregate index out of bounds"))?;
        target = Some((handle, index));
        current = child;
    }
    if indices.next().is_some() {
        return Err(err(position, "too many mutation indices"));
    }
    let (handle, index) = target.ok_or_else(|| err(position, "mutation path is empty"))?;
    let fields = objects
        .get_mut(handle.index() as usize)
        .ok_or_else(|| err(position, "invalid object handle"))?;
    let slot = fields
        .get_mut(index)
        .ok_or_else(|| err(position, "aggregate index out of bounds"))?;
    *slot = roots[1];
    finish_commit(objects, &mut roots, stage, arena, position)?;
    Ok(roots[0])
}

pub(super) fn values_equal(
    a: Value,
    b: Value,
    strings: &StringPool<'_>,
    arena: &Arena<Value>,
    program: &Program,
    position: Position,
) -> Result<bool, Error> {
    struct Context<'a> {
        strings: &'a StringPool<'a>,
        arena: &'a Arena<Value>,
        program: &'a Program,
        position: Position,
    }

    fn remember(
        memo: &mut HashMap<(Handle, Handle), bool>,
        key: (Handle, Handle),
        equal: bool,
        position: Position,
    ) -> Result<(), Error> {
        if memo.len() >= MAX_DEEP_EQ_MEMO_ENTRIES {
            return Err(resource_err(
                position,
                "aggregate equality memo limit exceeded",
            ));
        }
        memo.insert(key, equal);
        Ok(())
    }

    fn compare(
        a: Value,
        b: Value,
        context: &Context<'_>,
        active: &mut Vec<(Handle, Handle)>,
        memo: &mut HashMap<(Handle, Handle), bool>,
        depth: usize,
    ) -> Result<bool, Error> {
        let Context {
            strings,
            arena,
            program,
            position,
        } = *context;
        if depth > MAX_AGGREGATE_DEPTH {
            return Err(resource_err(
                position,
                "aggregate equality nesting limit exceeded",
            ));
        }
        if matches!(a, Value::Own(_)) || matches!(b, Value::Own(_)) {
            return Err(err(position, "own values cannot be compared"));
        }
        let is_function_object = |value: Value| match value {
            Value::Func(_) => true,
            Value::Obj { type_id, .. } => matches!(
                program.types.get(type_id.0 as usize),
                Some(crate::semantic::TypeDesc::Fn { .. })
            ),
            _ => false,
        };
        if is_function_object(a) || is_function_object(b) {
            return Err(err(position, "function values cannot be compared"));
        }
        Ok(match (a, b) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => strings
                .eq(a, b)
                .ok_or_else(|| err(position, "string index out of bounds"))?,
            (Value::Ref(a), Value::Ref(b)) => a == b,
            (Value::WeakRef(a), Value::WeakRef(b)) => a == b,
            (
                Value::Obj {
                    handle: a,
                    type_id: type_a,
                },
                Value::Obj {
                    handle: b,
                    type_id: type_b,
                },
            ) => {
                if let Some(equal) = memo.get(&(a, b)) {
                    *equal
                } else if type_a != type_b {
                    remember(memo, (a, b), false, position)?;
                    false
                } else {
                    if active.contains(&(a, b)) {
                        return Err(err(position, "cyclic arena object graph"));
                    }
                    let lhs = arena
                        .get(a)
                        .ok_or_else(|| err(position, "invalid object handle"))?;
                    let rhs = arena
                        .get(b)
                        .ok_or_else(|| err(position, "invalid object handle"))?;
                    if lhs.len() != rhs.len() {
                        remember(memo, (a, b), false, position)?;
                        false
                    } else {
                        active.push((a, b));
                        let mut equal = true;
                        for (x, y) in lhs.iter().zip(rhs) {
                            if !compare(*x, *y, context, active, memo, depth + 1)? {
                                equal = false;
                                break;
                            }
                        }
                        active.pop();
                        remember(memo, (a, b), equal, position)?;
                        equal
                    }
                }
            }
            _ => false,
        })
    }
    compare(
        a,
        b,
        &Context {
            strings,
            arena,
            program,
            position,
        },
        &mut Vec::new(),
        &mut HashMap::new(),
        0,
    )
}
