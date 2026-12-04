use super::format::{
    Decoder, check_bytecode_size, format_error, put_usize, reserve_item, reserve_items,
};
use super::{MAX_ITEMS, MAX_STRING_BYTES, V3, V4, V5, V6, V7, V8};
use crate::{Error, FunctionInfo, Program};

pub(super) fn encode_type_metadata(program: &Program, output: &mut Vec<u8>) -> Result<(), Error> {
    if !matches!(program.version, V5 | V6 | V7 | V8)
        && program.types.iter().any(|ty| {
            matches!(
                ty,
                crate::semantic::TypeDesc::Ref(_)
                    | crate::semantic::TypeDesc::WeakRef(_)
                    | crate::semantic::TypeDesc::Option(_)
            )
        })
    {
        return Err(format_error("bytecode version cannot contain V5 type tags"));
    }
    if program.types.len() > MAX_ITEMS
        || program.records.len() > MAX_ITEMS
        || program.function_types.len() > MAX_ITEMS
        || program.local_types.len() > MAX_ITEMS
        || program
            .records
            .iter()
            .any(|record| record.fields.len() > MAX_ITEMS)
        || program
            .function_types
            .iter()
            .any(|function| function.params.len() > MAX_ITEMS || function.locals.len() > MAX_ITEMS)
    {
        return Err(format_error("bytecode item limit exceeded"));
    }
    put_usize(output, program.types.len())?;
    for ty in &program.types {
        match ty {
            crate::semantic::TypeDesc::Int => {
                check_bytecode_size(output, 1)?;
                output.push(0);
            }
            crate::semantic::TypeDesc::Bool => {
                check_bytecode_size(output, 1)?;
                output.push(1);
            }
            crate::semantic::TypeDesc::String => {
                check_bytecode_size(output, 1)?;
                output.push(2);
            }
            crate::semantic::TypeDesc::Array(item) => {
                check_bytecode_size(output, 17)?;
                output.push(3);
                put_type_id(output, *item)?;
            }
            crate::semantic::TypeDesc::Record(record) => {
                check_bytecode_size(output, 17)?;
                output.push(4);
                put_usize(output, record.0 as usize)?;
            }
            crate::semantic::TypeDesc::Result { ok, err } => {
                check_bytecode_size(output, 17)?;
                output.push(5);
                put_type_id(output, *ok)?;
                put_type_id(output, *err)?;
            }
            crate::semantic::TypeDesc::Ref(item) => {
                check_bytecode_size(output, 9)?;
                output.push(6);
                put_type_id(output, *item)?;
            }
            crate::semantic::TypeDesc::WeakRef(item) => {
                check_bytecode_size(output, 9)?;
                output.push(7);
                put_type_id(output, *item)?;
            }
            crate::semantic::TypeDesc::Option(item) => {
                check_bytecode_size(output, 9)?;
                output.push(8);
                put_type_id(output, *item)?;
            }
            crate::semantic::TypeDesc::Fn { params, result } => {
                if !matches!(program.version, V7 | V8) {
                    return Err(format_error(
                        "bytecode version cannot contain V7 function types",
                    ));
                }
                if params.len() > MAX_ITEMS {
                    return Err(format_error("bytecode item limit exceeded"));
                }
                check_bytecode_size(output, 9)?;
                output.push(9);
                put_usize(output, params.len())?;
                for param in params {
                    put_type_id(output, *param)?;
                }
                put_type_id(output, *result)?;
            }
        }
    }
    put_usize(output, program.records.len())?;
    for record in &program.records {
        if record.name.len() > MAX_STRING_BYTES {
            return Err(format_error("bytecode string limit exceeded"));
        }
        check_bytecode_size(
            output,
            8usize
                .checked_add(record.name.len())
                .ok_or_else(|| format_error("bytecode length overflow"))?,
        )?;
        put_usize(output, record.name.len())?;
        output.extend_from_slice(record.name.as_bytes());
        put_usize(output, record.fields.len())?;
        for field in &record.fields {
            if field.name.len() > MAX_STRING_BYTES {
                return Err(format_error("bytecode string limit exceeded"));
            }
            check_bytecode_size(
                output,
                16usize
                    .checked_add(field.name.len())
                    .ok_or_else(|| format_error("bytecode length overflow"))?,
            )?;
            put_usize(output, field.name.len())?;
            output.extend_from_slice(field.name.as_bytes());
            put_type_id(output, field.ty)?;
        }
    }
    put_usize(output, program.function_types.len())?;
    for function in &program.function_types {
        let entries = function
            .params
            .len()
            .checked_add(function.locals.len())
            .ok_or_else(|| format_error("bytecode length overflow"))?;
        let required = 16usize
            .checked_add(
                entries
                    .checked_mul(8)
                    .ok_or_else(|| format_error("bytecode length overflow"))?,
            )
            .ok_or_else(|| format_error("bytecode length overflow"))?;
        check_bytecode_size(output, required)?;
        put_usize(output, function.params.len())?;
        for ty in &function.params {
            put_type_id(output, *ty)?;
        }
        put_type_id(output, function.result)?;
        put_usize(output, function.locals.len())?;
        for ty in &function.locals {
            put_type_id(output, *ty)?;
        }
    }
    check_bytecode_size(
        output,
        8usize
            .checked_add(
                program
                    .local_types
                    .len()
                    .checked_mul(8)
                    .ok_or_else(|| format_error("bytecode length overflow"))?,
            )
            .ok_or_else(|| format_error("bytecode length overflow"))?,
    )?;
    put_usize(output, program.local_types.len())?;
    for ty in &program.local_types {
        put_type_id(output, *ty)?;
    }
    Ok(())
}

fn put_type_id(output: &mut Vec<u8>, ty: crate::semantic::TypeId) -> Result<(), Error> {
    put_usize(output, ty.0 as usize)
}

pub(super) fn read_type_id(input: &mut Decoder<'_>) -> Result<crate::semantic::TypeId, Error> {
    let raw = input.usize()?;
    Ok(crate::semantic::TypeId(u32::try_from(raw).map_err(
        |_| format_error("type id exceeds format limit"),
    )?))
}

fn read_string(input: &mut Decoder<'_>) -> Result<String, Error> {
    let length = input.usize()?;
    if length > MAX_STRING_BYTES {
        return Err(format_error("bytecode string limit exceeded"));
    }
    Ok(std::str::from_utf8(input.take(length)?)
        .map_err(|_| format_error("invalid bytecode string encoding"))?
        .to_owned())
}

type TypeMetadata = (
    Vec<crate::semantic::TypeDesc>,
    Vec<crate::semantic::RecordLayout>,
    Vec<crate::FunctionTypeInfo>,
    Vec<crate::semantic::TypeId>,
);

pub(super) fn decode_type_metadata(
    input: &mut Decoder<'_>,
    version: u16,
    locals: usize,
    functions: &[FunctionInfo],
) -> Result<TypeMetadata, Error> {
    use crate::semantic::{RecordFieldLayout, RecordId, RecordLayout, TypeDesc};
    let type_count = input.count()?;
    if type_count < 3 {
        return Err(format_error("invalid bytecode type table"));
    }
    let mut types = Vec::new();
    for _ in 0..type_count {
        reserve_item(&mut types)?;
        types.push(match input.u8()? {
            0 => TypeDesc::Int,
            1 => TypeDesc::Bool,
            2 => TypeDesc::String,
            3 => TypeDesc::Array(read_type_id(input)?),
            4 => TypeDesc::Record(RecordId(
                u32::try_from(input.usize()?)
                    .map_err(|_| format_error("record id exceeds format limit"))?,
            )),
            5 if matches!(version, V3 | V4 | V5 | V6 | V7 | V8) => TypeDesc::Result {
                ok: read_type_id(input)?,
                err: read_type_id(input)?,
            },
            6 if matches!(version, V5 | V6 | V7 | V8) => TypeDesc::Ref(read_type_id(input)?),
            7 if matches!(version, V5 | V6 | V7 | V8) => TypeDesc::WeakRef(read_type_id(input)?),
            8 if matches!(version, V5 | V6 | V7 | V8) => TypeDesc::Option(read_type_id(input)?),
            9 if matches!(version, V7 | V8) => {
                let count = input.count()?;
                let mut params = Vec::new();
                reserve_items(&mut params, count)?;
                for _ in 0..count {
                    params.push(read_type_id(input)?);
                }
                TypeDesc::Fn {
                    params,
                    result: read_type_id(input)?,
                }
            }
            _ => return Err(format_error("invalid bytecode type tag")),
        });
    }
    let record_count = input.count()?;
    let mut records = Vec::new();
    for _ in 0..record_count {
        reserve_item(&mut records)?;
        let name = read_string(input)?;
        if records
            .iter()
            .any(|record: &RecordLayout| record.name == name)
        {
            return Err(format_error("duplicate record type name"));
        }
        let field_count = input.count()?;
        let mut fields = Vec::new();
        for _ in 0..field_count {
            reserve_item(&mut fields)?;
            let field_name = read_string(input)?;
            if fields
                .iter()
                .any(|field: &RecordFieldLayout| field.name == field_name)
            {
                return Err(format_error("duplicate record field name"));
            }
            fields.push(RecordFieldLayout {
                name: field_name,
                ty: read_type_id(input)?,
            });
        }
        records.push(RecordLayout { name, fields });
    }
    let function_type_count = input.count()?;
    if function_type_count != functions.len() {
        return Err(format_error("function signature count mismatch"));
    }
    let mut function_types = Vec::new();
    for function in functions {
        reserve_item(&mut function_types)?;
        let param_count = input.count()?;
        if param_count != function.params {
            return Err(format_error("function parameter metadata mismatch"));
        }
        let mut params = Vec::new();
        for _ in 0..param_count {
            reserve_item(&mut params)?;
            params.push(read_type_id(input)?);
        }
        let result = read_type_id(input)?;
        let local_count = input.count()?;
        if local_count != function.locals {
            return Err(format_error("function local metadata mismatch"));
        }
        let mut function_locals = Vec::new();
        for _ in 0..local_count {
            reserve_item(&mut function_locals)?;
            function_locals.push(read_type_id(input)?);
        }
        function_types.push(crate::FunctionTypeInfo {
            params,
            result,
            locals: function_locals,
            param_owns: vec![false; param_count],
            result_own: false,
            local_owns: vec![false; local_count],
            value_type: crate::semantic::TypeId(0),
            is_closure: false,
            captures: Vec::new(),
        });
    }
    let local_count = input.count()?;
    if local_count != locals {
        return Err(format_error("main local metadata mismatch"));
    }
    let mut local_types = Vec::new();
    for _ in 0..local_count {
        reserve_item(&mut local_types)?;
        local_types.push(read_type_id(input)?);
    }
    for (index, ty) in types.iter().enumerate() {
        match ty {
            TypeDesc::Int if index != 0 => {
                return Err(format_error("invalid primitive type ordering"));
            }
            TypeDesc::Bool if index != 1 => {
                return Err(format_error("invalid primitive type ordering"));
            }
            TypeDesc::String if index != 2 => {
                return Err(format_error("invalid primitive type ordering"));
            }
            TypeDesc::Array(item) if item.0 as usize >= types.len() => {
                return Err(format_error("array element type out of bounds"));
            }
            TypeDesc::Record(id) if id.0 as usize >= records.len() => {
                return Err(format_error("record type out of bounds"));
            }
            TypeDesc::Result { ok, err }
                if ok.0 as usize >= types.len() || err.0 as usize >= types.len() =>
            {
                return Err(format_error("result type argument out of bounds"));
            }
            TypeDesc::Ref(item) | TypeDesc::WeakRef(item) | TypeDesc::Option(item)
                if item.0 as usize >= types.len() =>
            {
                return Err(format_error("reference type argument out of bounds"));
            }
            TypeDesc::Fn { params, result }
                if params.iter().any(|ty| ty.0 as usize >= types.len())
                    || result.0 as usize >= types.len() =>
            {
                return Err(format_error("function type argument out of bounds"));
            }
            _ => {}
        }
    }
    if records
        .iter()
        .enumerate()
        .any(|(id, _)| types.get(3 + id) != Some(&TypeDesc::Record(RecordId(id as u32))))
    {
        return Err(format_error("record layout metadata mismatch"));
    }
    if records
        .iter()
        .flat_map(|record| &record.fields)
        .any(|field| field.ty.0 as usize >= types.len())
        || local_types
            .iter()
            .chain(function_types.iter().flat_map(|f| {
                f.params
                    .iter()
                    .chain(std::iter::once(&f.result))
                    .chain(f.locals.iter())
            }))
            .any(|ty| ty.0 as usize >= types.len())
    {
        return Err(format_error("type metadata reference out of bounds"));
    }
    Ok((types, records, function_types, local_types))
}
