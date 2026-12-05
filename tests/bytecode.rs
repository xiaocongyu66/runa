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
fn bytecode_roundtrip_and_rejects_malformed_input() {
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

    // One format generation now: capabilities are feature bits, not a ladder.
    let program = compile("print(true)").unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let golden_hex = "525541430101000000000000000300000000000000000000000000000000000000000000000000000000000000010115010000000000000001000000000000001c0300000000000000000102000000000000000000000000000000000000000000000000000000000000000000000000000000000001000000000000000100000000000000000000000000000000000000000000000100000000000000";
    let golden: Vec<u8> = (0..golden_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&golden_hex[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(bytes.as_slice(), golden.as_slice());

    for invalid in [
        &bytes[..bytes.len() - 1],
        &[bytes.as_slice(), &[0]].concat(),
    ] {
        assert!(runa::Program::from_bytes(invalid).is_err());
    }
    let mut invalid_magic = bytes.clone();
    invalid_magic[0] ^= 1;
    assert!(runa::Program::from_bytes(&invalid_magic).is_err());

    let mut invalid_major = bytes.clone();
    invalid_major[4] = 2;
    assert!(runa::Program::from_bytes(&invalid_major).is_err());

    let mut unknown_feature = bytes.clone();
    unknown_feature[5] |= 1 << 3;
    assert!(runa::Program::from_bytes(&unknown_feature).is_err());

    let mut invalid_opcode = bytes.clone();
    invalid_opcode[14] = 250;
    assert!(runa::Program::from_bytes(&invalid_opcode).is_err());
}

#[test]
fn function_control_flow_golden_bytes_are_unchanged() {
    // Section order and wire numbering are contractual, so pin them to exact
    // bytes. A new capability is a feature bit rather than a new format.
    let cases = [
        (
            "fn f() -> Int { return 1 }\nprint(f())\n",
            "5255414301010000000000000005000000000000000000000000000000000000000000000001000000000000001a000000000000000000000000000000000200000000000000070000000000000015020000000000000001000000000000001c0001000000000000001b000000000000000003000000000000000500000000000000000000000000000000000000000000000300000000000000000102000000000000000001000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000020000000000000001000000000000000000000000000000000000000000000001000000000000000100000000000000000000000000000000000000000000000100000000000000",
        ),
        (
            "fn f(flag: Bool) -> Int { if flag { return 1 } else { return 2 } }\nprint(f(true))\nprint(f(false))\n",
            "525541430101000000000000000f0000000000000000000000000000000000000000000000010000000000000001011a0000000000000000010000000000000002000000000000000700000000000000150200000000000000010000000000000001001a000000000000000001000000000000000300000000000000070000000000000015030000000000000001000000000000001c030000000000000000170c0000000000000001000000000000001b000000000000003f00000000000000000100000000000000000000000000000001000000000000001b000000000000000001000000000000001b3f01000000000000000100000000000000000000000000000001000000000000001b000000000000000002000000000000001b000000000000000007000000000000000f00000000000000010000000000000001000000000000000300000000000000000102000000000000000001000000000000000100000000000000010000000000000000000000000000000100000000000000010000000000000000000000000000000000000000000000000000000000000000000100000000000000000100000000000000000000000000000000000000000000000000020000000000000001000000000000000000000000000000000000000000000001000000000000000100000000000000010000000000000001000000000000000200000000000000",
        ),
    ];
    for (source, hex) in cases {
        let bytes = compile(source).unwrap().to_bytes().unwrap();
        let expected: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(bytes.as_slice(), expected.as_slice(), "source {source:?}");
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
fn entry_program_rejects_truncation_and_bad_metadata() {
    let program = compile("fn main() -> Result<Int, String> { return Ok(1) }").unwrap();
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

    // The format generation is a single byte.
    for major in [0u8, 2] {
        let mut bad_major = bytes.clone();
        bad_major[4] = major;
        assert!(runa::Program::from_bytes(&bad_major).is_err());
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
fn wide_record_program_rejects_truncation_and_trailing_data() {
    let program = compile(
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

    // Extended mutation paths have their own section; a corrupted count is
    // rejected rather than read as some other layout.
    let mut bad_path_count = bytes.clone();
    let index = bad_path_count.len() - 10;
    bad_path_count[index] ^= 0xff;
    assert!(runa::Program::from_bytes(&bad_path_count).is_err());
}
