use runa::{compile_legacy, run};

fn execute(program: &runa::Program) -> String {
    let mut output = Vec::new();
    run(program, &mut output, 100_000).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn v5_ref_option_program_round_trips_and_runs() {
    let source = r#"
var r = ref(1)
var weak = r.downgrade()
print(r.set(2))
match weak.upgrade() {
    Some(strong) { print(strong.get()) }
    None { print(0) }
}
drop(r)
match weak.upgrade() {
    Some(strong) { print(strong.get()) }
    None { print(1) }
}
"#;
    let program = compile_legacy(source).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    assert_eq!(execute(&program), "Ok(2)\nOk(2)\n1\n");
    assert_eq!(execute(&decoded), execute(&program));
}

#[test]
fn v5_preserves_extended_mutation_path_metadata() {
    let declarations = (0..17)
        .map(|index| format!("f{index}: Int"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = (0..17)
        .map(|index| format!("f{index}: {index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "type Big = {{ {declarations} }}\nvar value = Big {{ {values} }}\nvar r = ref(value)\nvalue.f16 = 42\nprint(value.f16)"
    );
    let program = compile_legacy(&source).unwrap();
    let bytes = program.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"RUAC");
    assert_eq!(bytes[4], 1);
    let decoded = runa::Program::from_bytes(&bytes).unwrap();
    assert_eq!(execute(&program), "42\n");
    assert_eq!(execute(&decoded), "42\n");
}
