#[allow(dead_code)]
mod common;

use runa::{ErrorKind, compile, compile_legacy, run, run_with_limits};

#[test]
fn aggregate_type_metadata_roundtrips_in_v2_bytecode() {
    let program = compile_legacy("type Point = { x: Int, y: Bool }\nprint(1)").unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    let mut output = Vec::new();
    run(&decoded, &mut output, 20).unwrap();
    assert_eq!(output, b"1\n");

    let mut invalid_metadata = bytes.clone();
    let trailing = invalid_metadata.len() - 1;
    invalid_metadata[trailing] = 0xff;
    assert!(runa::Program::from_bytes(&invalid_metadata).is_err());

    let mut invalid_field_type = bytes;
    let field_type_offset = invalid_field_type.len() - 24;
    invalid_field_type[field_type_offset..field_type_offset + 8]
        .copy_from_slice(&99u64.to_le_bytes());
    assert!(runa::Program::from_bytes(&invalid_field_type).is_err());
}

#[test]
fn aggregate_construction_projection_print_and_v2_roundtrip() {
    let source = "type Point = { x: Int, y: Bool }\nlet xs = [4, 5]\nlet p = Point { y: true, x: xs[1] }\nprint(xs)\nprint(xs[0])\nprint(p)\nprint(p.x)\nprint(p.y)";
    let program = compile(source).unwrap();
    for program in [
        program,
        runa::Program::from_bytes(&compile(source).unwrap().to_bytes().unwrap()).unwrap(),
    ] {
        let mut output = Vec::new();
        run(&program, &mut output, 100).unwrap();
        assert_eq!(output, b"[4, 5]\n4\nPoint { x: 5, y: true }\n5\ntrue\n");
    }

    let program = compile("let xs = [1, 2, 3]").unwrap();
    let error = run_with_limits(&program, &mut Vec::new(), 20, 10, 31).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
}

#[test]
fn mutation_verifier_matches_vm_operand_order_for_string_arrays() {
    let source = "var values: [String] = [\"old\"]\nvar i = 0\nvalues[i] = \"new\"\nprint(values)";
    let program = compile(source).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 50).unwrap();
    assert_eq!(output, b"[new]\n");

    let wrong_type =
        compile("var values: [String] = [\"old\"]\nvar i = 0\nvalues[i] = 5").unwrap_err();
    assert_eq!(wrong_type.kind(), ErrorKind::Type);
}

#[test]
fn aggregate_values_are_copied_across_function_boundaries() {
    let source = "type Point = { x: Int }\nfn update(p: Point) -> Point { var q = p\nq.x = 7\nreturn q }\nvar original = Point { x: 1 }\nlet changed = update(original)\nprint(original)\nprint(changed)";
    let program = compile(source).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 100).unwrap();
    assert_eq!(output, b"Point { x: 1 }\nPoint { x: 7 }\n");
}

#[test]
fn aggregate_mutation_quota_failure_is_resource_error() {
    let program = compile("type Point = { x: Int }\nvar p = Point { x: 1 }\np.x = 2").unwrap();
    let error = run_with_limits(&program, &mut Vec::new(), 30, 20, 32).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
}

#[test]
fn aggregate_mutation_preserves_copy_value_semantics() {
    let source = "type Point = { x: Int, ys: [Int] }\nvar a = [Point { x: 1, ys: [2, 3] }]\nvar b = a\na[0].ys[1] = 9\nprint(a)\nprint(b)";
    let program = compile(source).unwrap();
    let bytes = program.to_bytes().unwrap();
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    for program in [program, decoded] {
        let mut output = Vec::new();
        run(&program, &mut output, 100).unwrap();
        assert_eq!(
            output,
            b"[Point { x: 1, ys: [2, 9] }]\n[Point { x: 1, ys: [2, 3] }]\n"
        );
    }
}

#[test]
fn record_mutation_supports_more_than_fifteen_fields_in_v4() {
    let names = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q",
    ];
    let fields = names
        .iter()
        .map(|name| format!("{name}: Int"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = (0..names.len())
        .map(|index| format!("{}: {index}", names[index]))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "type Wide = {{ {fields} }}\nvar value = Wide {{ {values} }}\nprint(value.p)\nvalue.p = 99\nprint(value.p)\nprint(value.q)\nvalue.q = 77\nprint(value.q)"
    );
    let program = compile_legacy(&source).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    for program in [program, decoded] {
        let mut output = Vec::new();
        run(&program, &mut output, 100).unwrap();
        assert_eq!(output, b"15\n99\n16\n77\n");
    }
}

#[test]
fn mutation_paths_longer_than_fifteen_steps_roundtrip_in_v4() {
    let names = [
        "Base", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P",
    ];
    let mut source = String::from("type Base = { x: Int }\n");
    for index in 1..names.len() {
        source.push_str(&format!(
            "type {} = {{ inner: {} }}\n",
            names[index],
            names[index - 1]
        ));
    }
    let mut value = "Base { x: 1 }".to_string();
    for name in &names[1..] {
        value = format!("{name} {{ inner: {value} }}");
    }
    let path = format!("value.{}x", "inner.".repeat(names.len() - 1));
    source.push_str(&format!(
        "var value = {value}\n{path} = 99\nprint({path})\n"
    ));
    let program = compile_legacy(&source).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    for program in [program, decoded] {
        let mut output = Vec::new();
        run(&program, &mut output, 200).unwrap();
        assert_eq!(output, b"99\n");
    }
}

#[test]
fn native_collection_functions_execute_and_roundtrip() {
    let source = "print(length(\"hé🙂\"))\nprint(length([1, 2, 3]))\nprint(slice(\"héllo\", 1, 4))\nprint(slice(\"abc\", -2, 3))\nprint(slice([1, 2, 3], 1, 3))\nprint(join([\"a\", \"b\", \"\"], \":\"))\nprint(split(\"a::b:\", \":\"))\nprint(length(split(\"\", \",\")))\nprint(join([\"a\", \"b\"], \",\") == \"a,b\")\nprint(slice(\"abc\", 0, 2) == \"ab\")";
    let program = compile(source).unwrap();
    let decoded = runa::Program::from_bytes(&program.to_bytes().unwrap()).unwrap();
    let expected = b"3\n3\n\xc3\xa9ll\nbc\n[2, 3]\na:b:\n[a, , b, ]\n1\ntrue\ntrue\n";
    for program in [&program, &decoded, &program] {
        let mut output = Vec::new();
        run(program, &mut output, 200).unwrap();
        assert_eq!(output, expected);
    }
}

#[test]
fn native_collection_signature_errors_are_static() {
    for source in [
        "print(length(1))",
        "print(length(true))",
        "print(slice([1], 0, \"x\"))",
        "print(slice(\"x\", 0, true))",
        "print(join([1], \",\"))",
        "print(join([\"a\"], 1))",
        "print(split(\"x\", 1))",
    ] {
        let error = compile(source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Type, "{source}");
    }
}

#[test]
fn native_collection_runtime_bounds_and_empty_separator_are_rejected() {
    for source in [
        "print(slice(\"abc\", 0, 4))",
        "print(slice(\"abc\", 2, 1))",
        "print(slice(\"abc\", -4, 2))",
        "print(slice([1], 0, 2))",
        "print(split(\"abc\", \"\"))",
    ] {
        let program = compile(source).unwrap();
        let error = run(&program, &mut Vec::new(), 100).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Runtime, "{source}");
    }
}

#[test]
fn native_collection_results_obey_arena_and_string_quota() {
    let split = compile("let parts = split(\"aaaaaaaa,bbbbbbbb,cccccccc\", \",\")").unwrap();
    let error = run_with_limits(&split, &mut Vec::new(), 100, 100, 32).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource, "{error:?}");

    let slice = compile("let part = slice([1, 2, 3], 0, 3)").unwrap();
    let error = run_with_limits(&slice, &mut Vec::new(), 100, 100, 64).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Resource);
}

#[test]
fn native_array_slice_preserves_deep_copy_semantics() {
    let source = "type Point = { x: Int }\nvar original = [Point { x: 1 }]\nvar part = slice(original, 0, 1)\npart[0].x = 9\nprint(original)\nprint(part)";
    let program = compile(source).unwrap();
    let mut output = Vec::new();
    run(&program, &mut output, 200).unwrap();
    assert_eq!(output, b"[Point { x: 1 }]\n[Point { x: 9 }]\n");
}
