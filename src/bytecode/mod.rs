use crate::{
    Error, FunctionInfo, Program,
    vm::{Instruction, attach_position, split_instruction},
};

mod format;
mod instruction;
mod metadata;
#[cfg(test)]
mod tests;
mod type_graph;

use format::{Decoder, check_bytecode_size, format_error, put_usize, reserve_item, reserve_items};
use instruction::{put_instruction, read_instruction};
use metadata::{decode_type_metadata, encode_type_metadata, read_type_id};
pub(crate) use type_graph::validate_type_graph;

const MAGIC: &[u8; 4] = b"RUAC";
pub(crate) const V1: u16 = 1;
pub(crate) const V2: u16 = 2;
pub(crate) const V3: u16 = 3;
pub(crate) const V4: u16 = 4;
pub(crate) const V5: u16 = 5;
pub(crate) const V6: u16 = 6;
pub(crate) const V7: u16 = 7;
pub(crate) const V8: u16 = 8;
const MAX_ITEMS: usize = 1_000_000;
const MAX_POSITION_COMPONENT: usize = 1_000_000;
const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 128 * 1024 * 1024;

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
    let version = program.version;
    if version == V1
        && (!program.records.is_empty()
            || program.types.len() != 3
            || program.types.iter().any(|ty| {
                !matches!(
                    ty,
                    crate::semantic::TypeDesc::Int
                        | crate::semantic::TypeDesc::Bool
                        | crate::semantic::TypeDesc::String
                )
            }))
    {
        return Err(format_error(
            "V1 bytecode cannot contain aggregate type metadata",
        ));
    }
    if !matches!(version, V1 | V2 | V3 | V4 | V5 | V6 | V7 | V8) {
        return Err(format_error("unsupported bytecode version"));
    }
    if !matches!(version, V7 | V8)
        && program
            .types
            .iter()
            .any(|ty| matches!(ty, crate::semantic::TypeDesc::Fn { .. }))
    {
        return Err(format_error(
            "bytecode version cannot contain V7 function types",
        ));
    }
    if !matches!(version, V7 | V8)
        && program.code.iter().any(|instruction| {
            matches!(
                instruction,
                Instruction::FunctionRef(..)
                    | Instruction::MakeClosure(..)
                    | Instruction::CallIndirect(..)
            )
        })
    {
        return Err(format_error(
            "bytecode version cannot contain V7 operations",
        ));
    }
    output.extend_from_slice(&version.to_le_bytes());
    put_usize(&mut output, program.code.len())?;
    put_usize(&mut output, program.constants.len())?;
    put_usize(&mut output, program.locals)?;
    put_usize(&mut output, program.functions.len())?;
    for (instruction, position) in program.code.iter().zip(&program.positions) {
        if version == V1
            && matches!(
                instruction,
                Instruction::Mutate(..)
                    | Instruction::NativeLength(..)
                    | Instruction::NativeSlice(..)
                    | Instruction::NativeJoin(..)
                    | Instruction::NativeSplit(..)
            )
        {
            return Err(format_error("V1 bytecode cannot contain V2 operations"));
        }
        if version == V2
            && matches!(
                instruction,
                Instruction::Dup
                    | Instruction::ResultNew(..)
                    | Instruction::ResultIsOk(..)
                    | Instruction::ResultPayload(..)
            )
        {
            return Err(format_error("V2 bytecode cannot contain V3 operations"));
        }
        if !matches!(version, V4 | V5 | V6 | V7 | V8)
            && matches!(instruction, Instruction::MutatePath(..))
        {
            return Err(format_error(
                "bytecode version cannot contain V4 operations",
            ));
        }
        if !matches!(version, V5 | V6 | V7 | V8)
            && matches!(
                instruction,
                Instruction::RefNew(..)
                    | Instruction::RefGet(..)
                    | Instruction::RefSet(..)
                    | Instruction::WeakDowngrade(..)
                    | Instruction::WeakUpgrade(..)
                    | Instruction::OptionIsSome(..)
                    | Instruction::OptionPayload(..)
                    | Instruction::Pop(..)
                    | Instruction::DropSlot(..)
            )
        {
            return Err(format_error(
                "bytecode version cannot contain V5 operations",
            ));
        }
        put_instruction(&mut output, attach_position(*instruction, *position))?;
        check_bytecode_size(&output, 0)?;
    }
    for constant in &program.constants {
        if constant.len() > MAX_STRING_BYTES {
            return Err(format_error("bytecode string limit exceeded"));
        }
        check_bytecode_size(
            &output,
            8usize
                .checked_add(constant.len())
                .ok_or_else(|| format_error("bytecode length overflow"))?,
        )?;
        put_usize(&mut output, constant.len())?;
        output.extend_from_slice(constant.as_bytes());
    }
    for function in &program.functions {
        check_bytecode_size(&output, 40)?;
        put_usize(&mut output, function.id)?;
        put_usize(&mut output, function.entry)?;
        put_usize(&mut output, function.end)?;
        put_usize(&mut output, function.params)?;
        put_usize(&mut output, function.locals)?;
    }
    if matches!(version, V2 | V3 | V4 | V5 | V6 | V7 | V8) {
        encode_type_metadata(program, &mut output)?;
    }
    if matches!(version, V4 | V5 | V6 | V7 | V8) {
        if program.mutation_paths.len() > MAX_ITEMS {
            return Err(format_error("bytecode item limit exceeded"));
        }
        put_usize(&mut output, program.mutation_paths.len())?;
        for path in &program.mutation_paths {
            if path.len() > MAX_ITEMS {
                return Err(format_error("bytecode item limit exceeded"));
            }
            check_bytecode_size(
                &output,
                8usize
                    .checked_add(
                        path.len()
                            .checked_mul(4)
                            .ok_or_else(|| format_error("bytecode length overflow"))?,
                    )
                    .ok_or_else(|| format_error("bytecode length overflow"))?,
            )?;
            put_usize(&mut output, path.len())?;
            for step in path {
                output.extend_from_slice(&step.to_le_bytes());
            }
        }
    }
    if matches!(version, V3 | V4 | V5 | V6 | V7 | V8) {
        check_bytecode_size(&output, 1)?;
        output.push(u8::from(program.entry_function.is_some()));
        if let Some(entry) = program.entry_function {
            put_usize(&mut output, entry)?;
        }
    }
    program.verify()?;
    check_bytecode_size(&output, 0)?;
    if matches!(version, V6 | V7 | V8) {
        encode_own_metadata(program, &mut output)?;
    }
    if matches!(version, V7 | V8) {
        encode_function_metadata(program, &mut output)?;
    }
    if version == V8 {
        encode_region_budgets(program, &mut output)?;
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
    let version = u16::from_le_bytes(input.take(2)?.try_into().unwrap());
    if !matches!(version, V1 | V2 | V3 | V4 | V5 | V6 | V7 | V8) {
        return Err(format_error("unsupported bytecode version"));
    }
    let code_count = input.count()?;
    let constant_count = input.count()?;
    let locals = input.count()?;
    let function_count = input.count()?;
    if locals > code_count {
        return Err(format_error("invalid bytecode local count"));
    }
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
    let mut code = Vec::new();
    let mut positions = Vec::new();
    for _ in 0..code_count {
        reserve_item(&mut code)?;
        reserve_item(&mut positions)?;
        let (bare, position) = split_instruction(read_instruction(&mut input, version)?);
        code.push(bare);
        positions.push(position);
    }
    let mut constants = Vec::new();
    for _ in 0..constant_count {
        reserve_item(&mut constants)?;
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
    let mut functions = Vec::new();
    for _ in 0..function_count {
        reserve_item(&mut functions)?;
        functions.push(FunctionInfo {
            id: input.count()?,
            entry: input.count()?,
            end: input.count()?,
            params: input.count()?,
            locals: input.count()?,
        });
    }
    let (types, records, mut function_types, local_types) =
        if matches!(version, V2 | V3 | V4 | V5 | V6 | V7 | V8) {
            decode_type_metadata(&mut input, version, locals, &functions)?
        } else {
            (
                vec![
                    crate::semantic::TypeDesc::Int,
                    crate::semantic::TypeDesc::Bool,
                    crate::semantic::TypeDesc::String,
                ],
                Vec::new(),
                functions
                    .iter()
                    .map(|_| crate::FunctionTypeInfo {
                        params: Vec::new(),
                        result: crate::semantic::TypeId(0),
                        locals: Vec::new(),
                        param_owns: Vec::new(),
                        result_own: false,
                        local_owns: Vec::new(),
                        value_type: crate::semantic::TypeId(0),
                        is_closure: false,
                        captures: Vec::new(),
                    })
                    .collect(),
                {
                    let mut local_types = Vec::new();
                    reserve_items(&mut local_types, locals)?;
                    local_types.resize(locals, crate::semantic::TypeId(0));
                    local_types
                },
            )
        };
    let mutation_paths = if matches!(version, V4 | V5 | V6 | V7 | V8) {
        let path_count = input.count()?;
        let mut paths = Vec::new();
        for _ in 0..path_count {
            let path_len = input.count()?;
            if path_len == 0 {
                return Err(format_error("invalid extended mutation path metadata"));
            }
            let path_bytes = path_len
                .checked_mul(4)
                .ok_or_else(|| format_error("bytecode length overflow"))?;
            if path_bytes > input.bytes.len() - input.offset {
                return Err(format_error("truncated bytecode"));
            }
            let mut path = Vec::new();
            reserve_items(&mut path, path_len)?;
            for _ in 0..path_len {
                path.push(u32::from_le_bytes(
                    input
                        .take(4)?
                        .try_into()
                        .map_err(|_| format_error("invalid extended mutation path"))?,
                ));
            }
            reserve_item(&mut paths)?;
            paths.push(path);
        }
        paths
    } else {
        Vec::new()
    };
    let entry_function = if matches!(version, V3 | V4 | V5 | V6 | V7 | V8) {
        match input.u8()? {
            0 => None,
            1 => Some(input.usize()?),
            _ => return Err(format_error("invalid bytecode entry marker")),
        }
    } else {
        None
    };
    // Older formats have no ownership tail. Their metadata still needs the
    // same per-local shape as V6 so Program::verify can validate it uniformly.
    let mut local_owns = vec![false; locals];
    if matches!(version, V6 | V7 | V8) {
        local_owns = read_owns(&mut input, locals)?;
        for signature in &mut function_types {
            signature.result_own = read_own(&mut input)?;
            signature.param_owns = read_owns(&mut input, signature.params.len())?;
            signature.local_owns = read_owns(&mut input, signature.locals.len())?;
        }
    }
    if matches!(version, V7 | V8) {
        for signature in &mut function_types {
            signature.value_type = read_type_id(&mut input)?;
            signature.is_closure = read_own(&mut input)?;
            let count = input.count()?;
            if count
                > signature
                    .locals
                    .len()
                    .saturating_sub(signature.params.len())
            {
                return Err(format_error("capture metadata length mismatch"));
            }
            let mut captures = Vec::new();
            reserve_items(&mut captures, count)?;
            for index in 0..count {
                let ty = read_type_id(&mut input)?;
                let own = read_own(&mut input)?;
                let slot = input.count()?;
                if slot != signature.params.len() + index {
                    return Err(format_error("capture slot layout mismatch"));
                }
                captures.push(crate::CaptureMetadata { ty, own, slot });
            }
            signature.captures = captures;
        }
    }
    let region_budgets = if version == V8 {
        read_region_budgets(&mut input, functions.len() + 1)?
    } else {
        Vec::new()
    };
    if input.offset != bytes.len() {
        return Err(format_error("trailing bytecode data"));
    }
    let program = Program {
        version,
        code,
        positions,
        constants,
        locals,
        functions,
        types,
        records,
        function_types,
        local_types,
        local_owns,
        entry_function,
        mutation_paths,
        region_budgets,
    };
    if matches!(version, V5 | V6 | V7 | V8) {
        validate_type_graph(&program.types, &program.records)?;
    }
    program.verify()?;
    Ok(program)
}

fn encode_region_budgets(program: &Program, output: &mut Vec<u8>) -> Result<(), Error> {
    put_usize(output, program.region_budgets.len())?;
    for summary in &program.region_budgets {
        check_bytecode_size(output, 32)?;
        put_usize(output, summary.max_stack_slots)?;
        put_usize(output, summary.max_scope_depth)?;
        put_usize(output, summary.root_local_slots)?;
        put_usize(output, summary.max_active_slots)?;
    }
    check_bytecode_size(output, 0)
}

fn read_region_budgets(
    input: &mut Decoder<'_>,
    expected: usize,
) -> Result<Vec<crate::typed_verify::RegionBudgetSummary>, Error> {
    let count = input.count()?;
    if count != expected {
        return Err(format_error("region budget summary count mismatch"));
    }
    let mut summaries = Vec::new();
    reserve_items(&mut summaries, count)?;
    for _ in 0..count {
        summaries.push(crate::typed_verify::RegionBudgetSummary {
            max_stack_slots: input.count()?,
            max_scope_depth: input.count()?,
            root_local_slots: input.count()?,
            max_active_slots: input.count()?,
        });
    }
    Ok(summaries)
}

fn encode_function_metadata(program: &Program, output: &mut Vec<u8>) -> Result<(), Error> {
    for signature in &program.function_types {
        if signature.captures.len() > MAX_ITEMS {
            return Err(format_error("bytecode item limit exceeded"));
        }
        check_bytecode_size(output, 17)?;
        put_usize(output, signature.value_type.0 as usize)?;
        output.push(u8::from(signature.is_closure));
        put_usize(output, signature.captures.len())?;
        for capture in &signature.captures {
            check_bytecode_size(output, 17)?;
            put_usize(output, capture.ty.0 as usize)?;
            output.push(u8::from(capture.own));
            put_usize(output, capture.slot)?;
        }
    }
    check_bytecode_size(output, 0)
}

fn encode_own_metadata(program: &Program, output: &mut Vec<u8>) -> Result<(), Error> {
    put_usize(output, program.local_owns.len())?;
    for own in &program.local_owns {
        output.push(u8::from(*own));
    }
    for signature in &program.function_types {
        output.push(u8::from(signature.result_own));
        put_usize(output, signature.param_owns.len())?;
        for own in &signature.param_owns {
            output.push(u8::from(*own));
        }
        put_usize(output, signature.local_owns.len())?;
        for own in &signature.local_owns {
            output.push(u8::from(*own));
        }
    }
    check_bytecode_size(output, 0)
}

fn read_own(input: &mut Decoder<'_>) -> Result<bool, Error> {
    match input.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(format_error("invalid ownership boolean")),
    }
}

fn read_owns(input: &mut Decoder<'_>, expected: usize) -> Result<Vec<bool>, Error> {
    let count = input.count()?;
    if count != expected {
        return Err(format_error("ownership metadata length mismatch"));
    }
    let mut owns = Vec::new();
    reserve_items(&mut owns, count)?;
    for _ in 0..count {
        owns.push(match input.u8()? {
            0 => false,
            1 => true,
            _ => return Err(format_error("invalid ownership boolean")),
        });
    }
    Ok(owns)
}
