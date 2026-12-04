#[allow(dead_code)]
mod common;

use runa::{compile, compile_legacy, run};

#[test]
fn v2_bytecode_rejects_every_truncated_prefix_and_trailing_data() {
    let program = compile_legacy(
        "type Point = { x: Int }\nvar p = Point { x: 1 }\np.x = 2\nprint(length(split(\"a,b\", \",\")))",
    )
    .unwrap();
    let bytes = program.to_bytes().unwrap();
    for len in 0..bytes.len() {
        assert!(
            runa::Program::from_bytes(&bytes[..len]).is_err(),
            "prefix {len}"
        );
    }
    let mut trailing = bytes;
    trailing.push(0);
    assert!(runa::Program::from_bytes(&trailing).is_err());
}

#[test]
fn versioned_bytecode_roundtrip_and_rejects_malformed_input() {
    let source = "fn add(x: Int) -> Int { return x + 1 }\nprint(add(4))";
    for fuse in [false, true] {
        let program = runa::compile_with_fusion(source, fuse).unwrap();
        let bytes = program.to_bytes().unwrap();
        let decoded = runa::Program::from_bytes(&bytes).unwrap();
        let mut original_output = Vec::new();
        let mut decoded_output = Vec::new();
        run(&program, &mut original_output, 1000).unwrap();
        run(&decoded, &mut decoded_output, 1000).unwrap();
        assert_eq!(decoded_output, original_output);
    }

    let program = compile_legacy("print(true)").unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..6], b"RUAC\x01\x00");
    assert_eq!(bytes.len(), 58);
    let v1_hex = "5255414301000300000000000000000000000000000000000000000000000000000000000000010115010000000000000001000000000000001c";
    let v1_golden: Vec<u8> = (0..v1_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&v1_hex[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(bytes.as_slice(), v1_golden.as_slice());
    for invalid in [
        &bytes[..bytes.len() - 1],
        &[bytes.as_slice(), &[0]].concat(),
    ] {
        assert!(runa::Program::from_bytes(invalid).is_err());
    }
    let mut invalid_magic = bytes.clone();
    invalid_magic[0] ^= 1;
    assert!(runa::Program::from_bytes(&invalid_magic).is_err());
    let mut invalid_version = bytes.clone();
    invalid_version[4] = 3;
    assert!(runa::Program::from_bytes(&invalid_version).is_err());
    let mut invalid_opcode = bytes.clone();
    invalid_opcode[38] = 255;
    assert!(runa::Program::from_bytes(&invalid_opcode).is_err());
    let mut invalid_bool = bytes.clone();
    invalid_bool[39] = 2;
    assert!(runa::Program::from_bytes(&invalid_bool).is_err());
    let mut mislabeled_v2 = bytes.clone();
    mislabeled_v2[4] = 2;
    assert!(runa::Program::from_bytes(&mislabeled_v2).is_err());
    let mut invalid_position = bytes;
    invalid_position[41..49].copy_from_slice(&1_000_001u64.to_le_bytes());
    assert!(runa::Program::from_bytes(&invalid_position).is_err());

    let string_program = compile_legacy("print(\"é\")").unwrap();
    let mut invalid_utf8 = string_program.to_bytes().unwrap();
    let string_offset = invalid_utf8.len() - 2;
    invalid_utf8[string_offset] = 0xff;
    assert!(runa::Program::from_bytes(&invalid_utf8).is_err());

    let count_offset = 6;
    let mut excessive_count = program.to_bytes().unwrap();
    excessive_count[count_offset..count_offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(runa::Program::from_bytes(&excessive_count).is_err());
}

#[test]
fn v1_function_control_flow_golden_bytes_are_unchanged() {
    let cases = [
        (
            "fn f() -> Int { return 1 }\nprint(f())\n",
            "52554143010006000000000000000000000000000000000000000000000001000000000000001a000000000000000000000000000000000200000000000000070000000000000015020000000000000001000000000000001c0001000000000000001b1b00000000000000000300000000000000060000000000000000000000000000000000000000000000",
        ),
        (
            "fn f(flag: Bool) -> Int { if flag { return 1 } else { return 2 } }\nprint(f(true))\nprint(f(false))\n",
            "5255414301000f0000000000000000000000000000000000000000000000010000000000000001011a0000000000000000010000000000000002000000000000000700000000000000150200000000000000010000000000000001001a000000000000000001000000000000000300000000000000070000000000000015030000000000000001000000000000001c030000000000000000170c0000000000000001000000000000001b000000000000000001000000000000001b160e000000000000000002000000000000001b1b000000000000000007000000000000000f0000000000000001000000000000000100000000000000",
        ),
        (
            "fn f(flag: Bool) -> Int { while flag { return 1 }\nreturn 2 }\nprint(f(true))\nprint(f(false))\n",
            "5255414301000f0000000000000000000000000000000000000000000000010000000000000001011a0000000000000000010000000000000003000000000000000700000000000000150300000000000000010000000000000001001a000000000000000001000000000000000400000000000000070000000000000015040000000000000001000000000000001c030000000000000000170c0000000000000001000000000000001b000000000000000001000000000000001b1607000000000000000002000000000000001b1b000000000000000007000000000000000f0000000000000001000000000000000100000000000000",
        ),
    ];
    for (source, golden_hex) in cases {
        let golden: Vec<u8> = (0..golden_hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&golden_hex[index..index + 2], 16).unwrap())
            .collect();
        assert_eq!(compile_legacy(source).unwrap().to_bytes().unwrap(), golden);
    }
}

#[test]
fn v1_bytecode_rejects_oversized_function_counts_without_allocating() {
    let bytes = compile_legacy("fn f() -> Int { return 1 }\nprint(f())")
        .unwrap()
        .to_bytes()
        .unwrap();
    for offset in [bytes.len() - 16, bytes.len() - 8] {
        let mut malformed = bytes.clone();
        malformed[offset..offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(runa::Program::from_bytes(&malformed).is_err());
    }
}

#[test]
fn bytecode_roundtrip_preserves_runtime_error_position() {
    let program = compile("\nprint(1 / 0)").unwrap();
    let bytes = program.to_bytes().unwrap();
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    let original_error = run(&program, &mut Vec::new(), 100).unwrap_err();
    let decoded_error = run(&decoded, &mut Vec::new(), 100).unwrap_err();
    assert_eq!(original_error.kind(), decoded_error.kind());
    assert_eq!(original_error.position(), decoded_error.position());
}
#[test]
fn v3_bytecode_rejects_truncation_version_downgrades_and_bad_entry_metadata() {
    let program = compile_legacy("fn main() -> Result<Int, String> { return Ok(1) }").unwrap();
    let bytes = program.to_bytes().unwrap();
    for len in 0..bytes.len() {
        assert!(
            runa::Program::from_bytes(&bytes[..len]).is_err(),
            "prefix {len}"
        );
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(runa::Program::from_bytes(&trailing).is_err());

    for version in [1u16, 2] {
        let mut downgraded = bytes.clone();
        downgraded[4..6].copy_from_slice(&version.to_le_bytes());
        assert!(runa::Program::from_bytes(&downgraded).is_err());
    }

    let mut bad_marker = bytes.clone();
    let marker = bad_marker.len() - 9;
    bad_marker[marker] = 2;
    assert!(runa::Program::from_bytes(&bad_marker).is_err());

    let mut bad_entry = bytes;
    let entry = bad_entry.len() - 8;
    bad_entry[entry..].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(runa::Program::from_bytes(&bad_entry).is_err());
}

#[test]
fn v4_bytecode_rejects_truncation_trailing_data_and_version_downgrades() {
    let program = compile_legacy(
        "type Wide = { a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int, i: Int, j: Int, k: Int, l: Int, m: Int, n: Int, o: Int, p: Int, q: Int }\nvar value = Wide { a: 0, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, h: 7, i: 8, j: 9, k: 10, l: 11, m: 12, n: 13, o: 14, p: 15, q: 16 }\nvalue.q = 99\nprint(value.q)",
    )
    .unwrap();
    let bytes = program.to_bytes().unwrap();
    for len in 0..bytes.len() {
        assert!(
            runa::Program::from_bytes(&bytes[..len]).is_err(),
            "prefix {len}"
        );
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(runa::Program::from_bytes(&trailing).is_err());

    for version in [1u16, 2, 3] {
        let mut downgraded = bytes.clone();
        downgraded[4..6].copy_from_slice(&version.to_le_bytes());
        assert!(runa::Program::from_bytes(&downgraded).is_err());
    }
    let mut upgraded = bytes.clone();
    upgraded[4..6].copy_from_slice(&5u16.to_le_bytes());
    assert!(runa::Program::from_bytes(&upgraded).is_ok());

    let mut unsupported = bytes;
    unsupported[4..6].copy_from_slice(&6u16.to_le_bytes());
    assert!(runa::Program::from_bytes(&unsupported).is_err());
}
