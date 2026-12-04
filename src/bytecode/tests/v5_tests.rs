use super::super::format::{Decoder, put_usize};
use super::super::instruction::{put_instruction, read_instruction};
use super::super::{V1, V2, V3, V4, V5, decode, encode};
use crate::semantic::{RecordFieldLayout, RecordLayout, TypeDesc, TypeId};
use crate::{Position, Program, vm::Instruction};

fn position() -> Position {
    Position { line: 1, column: 1 }
}

fn header(version: u16, code: &[u8]) -> Vec<u8> {
    let mut bytes = b"RUAC".to_vec();
    bytes.extend_from_slice(&version.to_le_bytes());
    put_usize(&mut bytes, 1).unwrap(); // code
    put_usize(&mut bytes, 0).unwrap(); // constants
    put_usize(&mut bytes, 0).unwrap(); // locals
    put_usize(&mut bytes, 0).unwrap(); // functions
    bytes.extend_from_slice(code);
    bytes
}

fn tail(bytes: &mut Vec<u8>, version: u16) {
    put_usize(bytes, 0).unwrap(); // records
    put_usize(bytes, 0).unwrap(); // function signatures
    put_usize(bytes, 0).unwrap(); // main locals
    if matches!(version, V4 | V5) {
        put_usize(bytes, 0).unwrap(); // mutation paths
    }
    if matches!(version, V3 | V4 | V5) {
        bytes.push(0); // no entry function
    }
}

fn type_file(types: &[u8], extra_type_count: usize) -> Vec<u8> {
    let mut bytes = header(V5, &[28]);
    put_usize(&mut bytes, 3 + extra_type_count).unwrap();
    bytes.extend_from_slice(&[0, 1, 2]);
    bytes.extend_from_slice(types);
    put_usize(&mut bytes, 0).unwrap(); // records
    put_usize(&mut bytes, 0).unwrap();
    put_usize(&mut bytes, 0).unwrap();
    put_usize(&mut bytes, 1).unwrap(); // mutation paths
    put_usize(&mut bytes, 1).unwrap();
    bytes.extend_from_slice(&15u32.to_le_bytes());
    bytes.push(0);
    bytes
}

#[test]
fn v5_round_trip_uses_v4_layout() {
    let program = Program {
        version: V5,
        code: vec![Instruction::Halt],
        positions: vec![crate::Position { line: 1, column: 1 }],
        constants: Vec::new(),
        locals: 0,
        functions: Vec::new(),
        types: vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Ref(TypeId(0)),
            TypeDesc::WeakRef(TypeId(0)),
            TypeDesc::Option(TypeId(3)),
            TypeDesc::Result {
                ok: TypeId(0),
                err: TypeId(2),
            },
        ],
        records: Vec::new(),
        function_types: Vec::new(),
        local_types: Vec::new(),
        local_owns: Vec::new(),
        entry_function: None,
        mutation_paths: vec![vec![15]],
        region_budgets: Vec::new(),
    };
    // Start from the production encoder so this exercises the actual V5 layout.
    let bytes = encode(&program).unwrap();
    let program = decode(&bytes).unwrap();
    assert_eq!(program.version, V5);
    assert_eq!(
        program.types,
        vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Ref(TypeId(0)),
            TypeDesc::WeakRef(TypeId(0)),
            TypeDesc::Option(TypeId(3)),
            TypeDesc::Result {
                ok: TypeId(0),
                err: TypeId(2)
            },
        ]
    );
    assert_eq!(program.mutation_paths, vec![vec![15]]);
    assert_eq!(encode(&program).unwrap(), bytes);
    // No new metadata section: after local metadata comes the path table,
    // then exactly the V4 entry marker.
    let mut input = Decoder {
        bytes: &bytes,
        offset: 0,
    };
    input.take(4).unwrap();
    assert_eq!(
        u16::from_le_bytes(input.take(2).unwrap().try_into().unwrap()),
        V5
    );
    assert_eq!(input.count().unwrap(), 1);
    assert_eq!(input.count().unwrap(), 0);
    assert_eq!(input.count().unwrap(), 0);
    assert_eq!(input.count().unwrap(), 0);
    assert_eq!(input.u8().unwrap(), 28);
    assert_eq!(input.count().unwrap(), 7);
    for _ in 0..7 {
        match input.u8().unwrap() {
            0..=2 => {}
            3 | 4 | 6 | 7 | 8 => {
                input.take(8).unwrap();
            }
            5 => {
                input.take(16).unwrap();
            }
            tag => panic!("unexpected type tag {tag}"),
        }
    }
    assert_eq!(input.count().unwrap(), 0);
    assert_eq!(input.count().unwrap(), 0);
    assert_eq!(input.count().unwrap(), 0);
    assert_eq!(input.count().unwrap(), 1);
}

#[test]
fn v5_instruction_encodings_round_trip() {
    let ops = [
        Instruction::RefNew(3, position()),
        Instruction::RefGet(4, position()),
        Instruction::RefSet(4, position()),
        Instruction::WeakDowngrade(5, position()),
        Instruction::WeakUpgrade(6, position()),
        Instruction::OptionIsSome(position()),
        Instruction::OptionPayload(6, position()),
        Instruction::Pop(position()),
        Instruction::DropSlot(0, position()),
    ];
    for (index, op) in ops.into_iter().enumerate() {
        let mut bytes = Vec::new();
        put_instruction(&mut bytes, op).unwrap();
        assert_eq!(bytes[0], 46 + index as u8);
        let mut input = Decoder {
            bytes: &bytes,
            offset: 0,
        };
        let decoded = read_instruction(&mut input, V5).unwrap();
        assert_eq!(input.offset, bytes.len());
        let mut round_trip = Vec::new();
        put_instruction(&mut round_trip, decoded).unwrap();
        assert_eq!(round_trip, bytes);
    }
}

#[test]
fn old_versions_reject_v5_tags_and_opcodes() {
    for version in [V1, V2, V3, V4] {
        for tag in [6u8, 7, 8] {
            let mut bytes = header(version, &[28]);
            if version == V1 {
                bytes.extend_from_slice(&[tag]);
            } else {
                put_usize(&mut bytes, 3).unwrap();
                bytes.extend_from_slice(&[0, 1, 2, tag]);
            }
            if tag != 6 {
                put_usize(&mut bytes, 0).unwrap();
            }
            assert!(
                decode(&bytes).is_err(),
                "version {version} accepted tag {tag}"
            );
        }
        for tag in 46u8..=54 {
            let mut operands = Vec::new();
            if matches!(tag, 46..=50 | 52 | 54) {
                put_usize(&mut operands, 0).unwrap();
            }
            put_usize(&mut operands, 1).unwrap();
            put_usize(&mut operands, 1).unwrap();
            let mut bytes = vec![tag];
            bytes.extend_from_slice(&operands);
            let mut input = Decoder {
                bytes: &bytes,
                offset: 0,
            };
            assert!(read_instruction(&mut input, version).is_err());
            assert!(decode(&header(version, &[tag])).is_err());
        }
    }
}

#[test]
fn v5_rejects_unknown_tags_opcodes_and_oversized_slots() {
    let mut bytes = type_file(&[9], 1);
    assert!(decode(&bytes).is_err());
    let mut unknown_opcode = header(V5, &[55]);
    put_usize(&mut unknown_opcode, 3).unwrap();
    unknown_opcode.extend_from_slice(&[0, 1, 2]);
    tail(&mut unknown_opcode, V5);
    assert!(decode(&unknown_opcode).is_err());
    let mut slot = vec![54];
    put_usize(&mut slot, usize::MAX).unwrap();
    put_usize(&mut slot, 1).unwrap();
    put_usize(&mut slot, 1).unwrap();
    let mut input = Decoder {
        bytes: &slot,
        offset: 0,
    };
    assert!(matches!(
        read_instruction(&mut input, V5).unwrap(),
        Instruction::DropSlot(slot, p) if slot == usize::MAX && p == position()
    ));
    bytes.clear();
    bytes.extend_from_slice(&header(V5, &[54]));
    put_usize(&mut bytes, 0).unwrap();
    put_usize(&mut bytes, 1).unwrap();
    put_usize(&mut bytes, 1).unwrap();
    put_usize(&mut bytes, 3).unwrap();
    bytes.extend_from_slice(&[0, 1, 2]);
    tail(&mut bytes, V5);
    assert!(decode(&bytes).is_err());
}

#[test]
fn v5_rejects_truncation_and_trailing_data() {
    let mut types = vec![6];
    put_usize(&mut types, 0).unwrap();
    let bytes = type_file(&types, 1);
    for length in 0..bytes.len() {
        assert!(
            decode(&bytes[..length]).is_err(),
            "accepted prefix {length}"
        );
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(decode(&trailing).is_err());
}

#[test]
fn v5_rejects_malicious_type_graphs() {
    let mut cyclic = vec![6];
    put_usize(&mut cyclic, 3).unwrap();
    assert!(decode(&type_file(&cyclic, 1)).is_err());
    // One record with a field pointing back to type 3.
    let mut malicious = header(V5, &[28]);
    put_usize(&mut malicious, 4).unwrap();
    malicious.extend_from_slice(&[0, 1, 2, 4]);
    put_usize(&mut malicious, 0).unwrap();
    put_usize(&mut malicious, 1).unwrap();
    put_usize(&mut malicious, 1).unwrap();
    malicious.push(b'R');
    put_usize(&mut malicious, 1).unwrap();
    put_usize(&mut malicious, 1).unwrap();
    malicious.push(b'f');
    put_usize(&mut malicious, 3).unwrap();
    put_usize(&mut malicious, 0).unwrap();
    put_usize(&mut malicious, 0).unwrap();
    put_usize(&mut malicious, 0).unwrap();
    malicious.push(0);
    assert!(decode(&malicious).is_err());
    let mut out_of_bounds = vec![6];
    put_usize(&mut out_of_bounds, u32::MAX as usize).unwrap();
    assert!(decode(&type_file(&out_of_bounds, 1)).is_err());
    let mut too_wide = vec![6];
    put_usize(&mut too_wide, (u32::MAX as usize) + 1).unwrap();
    assert!(decode(&type_file(&too_wide, 1)).is_err());
    let mut deep = Vec::new();
    for index in 0..257 {
        deep.push(6);
        put_usize(&mut deep, 3 + index).unwrap();
    }
    assert!(decode(&type_file(&deep, 257)).is_err());
}

#[test]
fn type_graph_is_iterative_at_depth_boundary() {
    let mut types = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Ref(TypeId(2)),
    ];
    for index in 0..254 {
        types.push(TypeDesc::Ref(TypeId(3 + index)));
    }
    let records: Vec<RecordLayout> = Vec::new();
    super::super::validate_type_graph(&types, &records).unwrap();
    types.push(TypeDesc::Ref(TypeId(257)));
    assert!(super::super::validate_type_graph(&types, &records).is_err());
    let recursive_record = vec![
        TypeDesc::Int,
        TypeDesc::Bool,
        TypeDesc::String,
        TypeDesc::Record(crate::semantic::RecordId(0)),
    ];
    let records = vec![RecordLayout {
        name: "R".to_string(),
        fields: vec![RecordFieldLayout {
            name: "self".to_string(),
            ty: TypeId(3),
        }],
    }];
    assert!(super::super::validate_type_graph(&recursive_record, &records).is_err());
}

#[test]
fn v5_decode_fills_legacy_ownership_shapes() {
    let program = Program {
        version: V5,
        code: vec![Instruction::Halt, Instruction::Int(1), Instruction::Return],
        positions: vec![crate::Position { line: 1, column: 1 }; 3],
        constants: Vec::new(),
        locals: 1,
        functions: vec![crate::FunctionInfo {
            id: 0,
            entry: 1,
            end: 3,
            params: 1,
            locals: 1,
        }],
        types: vec![TypeDesc::Int, TypeDesc::Bool, TypeDesc::String],
        records: Vec::new(),
        function_types: vec![crate::FunctionTypeInfo {
            params: vec![TypeId(0)],
            result: TypeId(0),
            locals: vec![TypeId(0)],
            param_owns: vec![false],
            result_own: false,
            local_owns: vec![false],
            value_type: TypeId(0),
            is_closure: false,
            captures: Vec::new(),
        }],
        local_types: vec![TypeId(0)],
        local_owns: vec![false],
        entry_function: None,
        mutation_paths: Vec::new(),
        region_budgets: Vec::new(),
    };
    let decoded = decode(&encode(&program).unwrap()).unwrap();
    assert_eq!(decoded.local_owns, vec![false]);
    assert_eq!(decoded.function_types[0].param_owns, vec![false]);
    assert!(!decoded.function_types[0].result_own);
    assert_eq!(decoded.function_types[0].local_owns, vec![false]);
}
