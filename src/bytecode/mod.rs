use crate::{
    Error, FunctionInfo, Program,
    vm::{attach_position, split_instruction},
};

mod format;
mod instruction;
mod metadata;
#[cfg(test)]
mod tests;
mod type_graph;

use format::{
    Decoder, check_bytecode_size, format_error, format_error_owned, put_usize, reserve_item,
    reserve_items,
};
use instruction::{put_instruction, read_instruction};
use metadata::{decode_type_metadata, encode_type_metadata, read_type_id};
pub(crate) use type_graph::validate_type_graph;

const MAGIC: &[u8; 4] = b"RUAC";

/// The on-disk format generation. This only changes on an incompatible rewrite
/// of the serialization layout (for example switching from a stack machine to a
/// register machine), never to signal a new capability.
pub(crate) const FORMAT_MAJOR: u8 = 1;
const FORMAT_MAJOR_BYTES: usize = 1;
const FEATURE_BYTES: usize = 8;

/// A payload capability. Adding one is a compatible change: existing files keep
/// their features and a reader only rejects a file whose features it does not
/// understand. There is deliberately no version number to bump.
pub(crate) mod features {
    /// Natives are reached through one `NativeCall(fn_id, argc)` instruction.
    pub const NATIVE_CALL: u64 = 1 << 0;

    /// Every feature this implementation can read and execute.
    pub const SUPPORTED: u64 = NATIVE_CALL;
}

/// Names for the bits a reader may not understand, so a rejection can say which
/// capability is missing instead of reporting an opaque set of bits.
///
/// The mask decides rejection; this table only supplies the label. A bit with no
/// label still rejects, described numerically, so adding a capability without a
/// name cannot silently make an unreadable file readable.
const FEATURE_NAMES: &[(u64, &str)] = &[(features::NATIVE_CALL, "native call")];

fn unsupported_features(features: u64) -> Vec<String> {
    let unknown = features & !features::SUPPORTED;
    let mut named = FEATURE_NAMES
        .iter()
        .filter(|(bit, _)| unknown & bit != 0)
        .map(|(_, name)| (*name).to_owned())
        .collect::<Vec<_>>();
    let labelled = FEATURE_NAMES.iter().fold(0u64, |mask, (bit, _)| mask | bit);
    let unnamed = unknown & !labelled;
    if unnamed != 0 {
        named.push(format!("bitmask {unnamed:#x}"));
    }
    named
}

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
    output.push(FORMAT_MAJOR);
    output.extend_from_slice(&program.features.to_le_bytes());
    put_usize(&mut output, program.code.len())?;
    put_usize(&mut output, program.constants.len())?;
    put_usize(&mut output, program.locals)?;
    put_usize(&mut output, program.functions.len())?;
    for (instruction, position) in program.code.iter().zip(&program.positions) {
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
    encode_type_metadata(program, &mut output)?;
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
    check_bytecode_size(&output, 1)?;
    output.push(u8::from(program.entry_function.is_some()));
    if let Some(entry) = program.entry_function {
        put_usize(&mut output, entry)?;
    }
    program.verify()?;
    check_bytecode_size(&output, 0)?;
    encode_own_metadata(program, &mut output)?;
    encode_function_metadata(program, &mut output)?;
    encode_region_budgets(program, &mut output)?;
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
    let major = input.take(FORMAT_MAJOR_BYTES)?[0];
    if major != FORMAT_MAJOR {
        return Err(format_error("unsupported bytecode format"));
    }
    let features = u64::from_le_bytes(input.take(FEATURE_BYTES)?.try_into().unwrap());
    let unknown = unsupported_features(features);
    if !unknown.is_empty() {
        return Err(format_error_owned(format!(
            "bytecode requires unsupported features: {}",
            unknown.join(", ")
        )));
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
        let (bare, position) = split_instruction(read_instruction(&mut input)?);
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
        decode_type_metadata(&mut input, locals, &functions)?;
    let mutation_paths = {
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
    };
    let entry_function = match input.u8()? {
        0 => None,
        1 => Some(input.usize()?),
        _ => return Err(format_error("invalid bytecode entry marker")),
    };
    // Every format carries the ownership tail, so Program::verify validates it
    // uniformly and there is no older-format branch to special-case.
    let mut local_owns = vec![false; locals];
    local_owns = read_owns(&mut input, locals)?;
    for signature in &mut function_types {
        signature.result_own = read_own(&mut input)?;
        signature.param_owns = read_owns(&mut input, signature.params.len())?;
        signature.local_owns = read_owns(&mut input, signature.locals.len())?;
    }
    {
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
    // The summaries in the file are re-derived during verification; what the
    // decoder checks here is that the section is present, well-formed, and the
    // right length, so a reader need not reproduce the compiler's byte-exact
    // accounting to build an equivalent file.
    let file_region_budgets = read_region_budgets(&mut input, functions.len() + 1)?;
    let region_budgets = file_region_budgets;
    if input.offset != bytes.len() {
        return Err(format_error("trailing bytecode data"));
    }
    let program = Program {
        features,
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
    validate_type_graph(&program.types, &program.records)?;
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
