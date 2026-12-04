use runa::Program;

const V1: u16 = 1;
const V2: u16 = 2;
const V3: u16 = 3;
const V4: u16 = 4;
const V5: u16 = 5;
const V6: u16 = 6;
const V7: u16 = 7;

fn word(value: usize) -> Vec<u8> {
    (value as u64).to_le_bytes().to_vec()
}

fn pos() -> Vec<u8> {
    let mut bytes = word(1);
    bytes.extend(word(1));
    bytes
}

fn op(tag: u8, operands: &[usize]) -> Vec<u8> {
    let mut bytes = vec![tag];
    for operand in operands {
        bytes.extend(word(*operand));
    }
    bytes
}

fn positioned(tag: u8, operands: &[usize]) -> Vec<u8> {
    let mut bytes = op(tag, operands);
    bytes.extend(pos());
    bytes
}

fn int(value: i64) -> Vec<u8> {
    let mut bytes = vec![0];
    bytes.extend(value.to_le_bytes());
    bytes
}

fn make_closure(template: usize, count: usize, own: bool) -> Vec<u8> {
    let mut bytes = op(61, &[template, count]);
    bytes.push(u8::from(own));
    bytes.extend(pos());
    bytes
}

fn fn_type(params: &[usize], result: usize) -> Vec<u8> {
    let mut bytes = vec![9];
    bytes.extend(word(params.len()));
    for param in params {
        bytes.extend(word(*param));
    }
    bytes.extend(word(result));
    bytes
}

fn unary_type(tag: u8, ty: usize) -> Vec<u8> {
    let mut bytes = vec![tag];
    bytes.extend(word(ty));
    bytes
}

#[derive(Clone)]
struct Capture {
    ty: usize,
    own: bool,
    slot: usize,
}

#[derive(Clone)]
struct Signature {
    params: Vec<usize>,
    result: usize,
    locals: Vec<usize>,
    param_owns: Vec<bool>,
    result_own: bool,
    local_owns: Vec<bool>,
    value_type: usize,
    is_closure: bool,
    captures: Vec<Capture>,
}

impl Signature {
    fn new(params: Vec<usize>, result: usize, locals: Vec<usize>, value_type: usize) -> Self {
        Self {
            param_owns: vec![false; params.len()],
            result_own: false,
            local_owns: vec![false; locals.len()],
            params,
            result,
            locals,
            value_type,
            is_closure: false,
            captures: Vec::new(),
        }
    }

    fn closure(mut self, captures: Vec<Capture>) -> Self {
        self.is_closure = true;
        self.captures = captures;
        self
    }
}

#[derive(Clone)]
struct Fixture {
    version: u16,
    code: Vec<Vec<u8>>,
    locals: usize,
    local_types: Vec<usize>,
    local_owns: Vec<bool>,
    signatures: Vec<Signature>,
    function_ranges: Vec<(usize, usize)>,
    types: Vec<Vec<u8>>,
    records: Vec<Vec<u8>>,
}

impl Fixture {
    fn new(code: Vec<Vec<u8>>, locals: usize) -> Self {
        Self {
            version: V7,
            code,
            locals,
            local_types: vec![0; locals],
            local_owns: vec![false; locals],
            signatures: Vec::new(),
            function_ranges: Vec::new(),
            types: vec![vec![0], vec![1], vec![2]],
            records: Vec::new(),
        }
    }

    fn function(&mut self, signature: Signature, body: Vec<Vec<u8>>) {
        let entry = self.code.len();
        let end = entry + body.len();
        self.code.extend(body);
        self.function_ranges.push((entry, end));
        self.signatures.push(signature);
    }

    fn function_tail(&self) -> Vec<u8> {
        let mut tail = Vec::new();
        for signature in &self.signatures {
            tail.extend(word(signature.value_type));
            tail.push(u8::from(signature.is_closure));
            tail.extend(word(signature.captures.len()));
            for capture in &signature.captures {
                tail.extend(word(capture.ty));
                tail.push(u8::from(capture.own));
                tail.extend(word(capture.slot));
            }
        }
        tail
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = b"RUAC".to_vec();
        bytes.extend(self.version.to_le_bytes());
        bytes.extend(word(self.code.len()));
        bytes.extend(word(0)); // constants
        bytes.extend(word(self.locals));
        bytes.extend(word(self.signatures.len()));
        for instruction in &self.code {
            bytes.extend(instruction);
        }
        for (id, (entry, end)) in self.function_ranges.iter().enumerate() {
            bytes.extend(word(id));
            bytes.extend(word(*entry));
            bytes.extend(word(*end));
            let signature = &self.signatures[id];
            bytes.extend(word(signature.params.len()));
            bytes.extend(word(signature.locals.len()));
        }
        if self.version >= V2 {
            bytes.extend(word(self.types.len()));
            for ty in &self.types {
                bytes.extend(ty);
            }
            bytes.extend(word(self.records.len()));
            for record in &self.records {
                bytes.extend(record);
            }
            bytes.extend(word(self.signatures.len()));
            for signature in &self.signatures {
                bytes.extend(word(signature.params.len()));
                for ty in &signature.params {
                    bytes.extend(word(*ty));
                }
                bytes.extend(word(signature.result));
                bytes.extend(word(signature.locals.len()));
                for ty in &signature.locals {
                    bytes.extend(word(*ty));
                }
            }
            bytes.extend(word(self.local_types.len()));
            for ty in &self.local_types {
                bytes.extend(word(*ty));
            }
        }
        if self.version >= V4 {
            bytes.extend(word(0)); // mutation paths
        }
        if self.version >= V3 {
            bytes.push(0); // no entry function
        }
        if self.version >= V6 {
            bytes.extend(word(self.local_owns.len()));
            for own in &self.local_owns {
                bytes.push(u8::from(*own));
            }
            for signature in &self.signatures {
                bytes.push(u8::from(signature.result_own));
                bytes.extend(word(signature.param_owns.len()));
                for own in &signature.param_owns {
                    bytes.push(u8::from(*own));
                }
                bytes.extend(word(signature.local_owns.len()));
                for own in &signature.local_owns {
                    bytes.push(u8::from(*own));
                }
            }
        }
        if self.version >= V7 {
            bytes.extend(self.function_tail());
        }
        bytes
    }

    fn decode(&self) -> Result<Program, runa::Error> {
        Program::from_bytes(&self.bytes())
    }
}

fn halt() -> Vec<u8> {
    vec![28]
}

fn top_level_fixture() -> Fixture {
    let mut fixture = Fixture::new(
        vec![
            positioned(60, &[0]),
            op(4, &[0]),
            op(3, &[0]),
            int(11),
            positioned(62, &[3, 1]),
            op(4, &[1]),
            halt(),
        ],
        2,
    );
    fixture.types.push(fn_type(&[0], 0));
    fixture.local_types = vec![3, 0];
    fixture.function(
        Signature::new(vec![0], 0, vec![0], 3),
        vec![op(3, &[0]), vec![27]],
    );
    fixture
}

fn closure_fixture(own: bool) -> Fixture {
    let mut code = vec![int(7)];
    if own {
        code.push(positioned(55, &[0]));
    }
    code.extend([
        make_closure(0, 1, own),
        op(4, &[0]),
        if own {
            positioned(56, &[0])
        } else {
            op(3, &[0])
        },
        int(8),
        positioned(62, &[3, 1]),
        positioned(53, &[]),
        halt(),
    ]);
    let mut fixture = Fixture::new(code, 1);
    fixture.types.push(fn_type(&[0], 0));
    fixture.local_types = vec![3];
    fixture.local_owns = vec![own];
    let mut signature = Signature::new(vec![0], 0, vec![0, 0], 3).closure(vec![Capture {
        ty: 0,
        own,
        slot: 1,
    }]);
    signature.local_owns = vec![false, own];
    fixture.function(signature, vec![op(3, &[0]), vec![27]]);
    fixture
}

#[test]
fn v7_round_trip_preserves_function_values_and_closure_metadata() {
    let mut composite = top_level_fixture();
    composite.types.extend([
        unary_type(6, 3), // Ref<fn(Int) -> Int>
        unary_type(7, 3), // WeakRef<fn(Int) -> Int>
        unary_type(8, 3), // Option<fn(Int) -> Int>
        unary_type(3, 3), // Array<fn(Int) -> Int>
        {
            let mut result = vec![5];
            result.extend(word(3));
            result.extend(word(2));
            result
        },
    ]);
    for fixture in [
        top_level_fixture(),
        closure_fixture(false),
        closure_fixture(true),
        composite,
    ] {
        let bytes = fixture.bytes();
        assert_eq!(&bytes[4..6], &V7.to_le_bytes());
        let program = fixture.decode().unwrap();
        assert_eq!(program.to_bytes().unwrap(), bytes);
    }
}

#[test]
fn v7_rejects_invalid_function_type_edges_cycles_and_depth() {
    for ty in [fn_type(&[99], 0), fn_type(&[3], 0), fn_type(&[], 99)] {
        let mut fixture = top_level_fixture();
        fixture.types[3] = ty;
        assert!(fixture.decode().is_err());
    }
    let mut fixture = top_level_fixture();
    fixture.types.truncate(3);
    for _ in 0..260 {
        let id = fixture.types.len();
        fixture.types.push(fn_type(&[id - 1], 0));
    }
    assert!(fixture.decode().is_err());

    let mut fixture = top_level_fixture();
    fixture.types[3] = fn_type(&[], 0);
    fixture.signatures[0].value_type = 3;
    assert!(fixture.decode().is_err());
}

#[test]
fn v7_rejects_template_confusion_and_direct_calls_to_captured_templates() {
    let mut fixture = top_level_fixture();
    fixture.code[0] = make_closure(0, 0, false);
    assert!(fixture.decode().is_err());

    for fixture in [closure_fixture(false), closure_fixture(true)] {
        let mut function_ref = fixture.clone();
        function_ref.code = vec![positioned(60, &[0]), halt()];
        assert!(function_ref.decode().is_err());

        let mut direct = closure_fixture(false);
        direct.code = vec![int(1), positioned(26, &[0, 1]), halt()];
        assert!(direct.decode().is_err());
    }
}

#[test]
fn v7_checks_capture_count_types_ownership_and_layout() {
    for fixture in [closure_fixture(false), closure_fixture(true)] {
        let mut count = fixture.clone();
        count.code[if count.local_owns[0] { 2 } else { 1 }] =
            make_closure(0, 0, count.local_owns[0]);
        assert!(count.decode().is_err());

        let mut wrong_type = fixture;
        wrong_type.types.push(vec![1]);
        wrong_type.signatures[0].captures[0].ty = 3;
        assert!(wrong_type.decode().is_err());
    }
    let mut wrong_own = closure_fixture(false);
    wrong_own.code[1] = make_closure(0, 1, true);
    assert!(wrong_own.decode().is_err());
    let mut bad_bool = closure_fixture(false);
    bad_bool.code[1][17] = 2;
    assert!(bad_bool.decode().is_err());
    let mut wrong_own = closure_fixture(true);
    wrong_own.code[2] = make_closure(0, 1, false);
    assert!(wrong_own.decode().is_err());
    let mut stack_type = closure_fixture(false);
    stack_type.code[0] = vec![1, 0];
    assert!(stack_type.decode().is_err());
    let mut stack_type = closure_fixture(false);
    stack_type.signatures[0].captures[0].ty = 1;
    stack_type.signatures[0].locals[1] = 1;
    assert!(stack_type.decode().is_err());

    let mut misplaced = closure_fixture(false);
    misplaced.signatures[0].captures[0].slot = 0;
    assert!(misplaced.decode().is_err());
    let mut bad_local = closure_fixture(false);
    bad_local.signatures[0].locals[1] = 1;
    assert!(bad_local.decode().is_err());
    let mut bad_local_own = closure_fixture(false);
    bad_local_own.signatures[0].local_owns[1] = true;
    assert!(bad_local_own.decode().is_err());
}

#[test]
fn v7_checks_indirect_callee_arity_arguments_and_owned_consumption() {
    let mut callee_type = top_level_fixture();
    callee_type.code[4] = positioned(62, &[1, 1]);
    assert!(callee_type.decode().is_err());
    let mut argc = top_level_fixture();
    argc.code[4] = positioned(62, &[3, 0]);
    assert!(argc.decode().is_err());
    let mut argument = top_level_fixture();
    argument.code[3] = vec![1, 0];
    assert!(argument.decode().is_err());
    let mut owned_argument = top_level_fixture();
    owned_argument.code[3] = int(11);
    owned_argument.code.insert(4, positioned(55, &[0]));
    assert!(owned_argument.decode().is_err());

    // An owned callee is consumed by the call, not copied or leaked.
    let owned_callee = closure_fixture(true);
    owned_callee.decode().unwrap();

    // Calling the same owned callee twice is a static use-after-move.
    let mut twice = closure_fixture(true);
    twice.code.splice(
        5..5,
        [
            positioned(56, &[0]),
            int(9),
            positioned(62, &[3, 1]),
            positioned(53, &[]),
        ],
    );
    assert!(twice.decode().is_err());
}

#[test]
fn v7_function_values_reject_equality_and_own_signatures() {
    let mut equality = top_level_fixture();
    equality
        .code
        .splice(1..1, [op(41, &[]), positioned(15, &[])]);
    assert!(equality.decode().is_err());
    let mut deep = top_level_fixture();
    deep.code.splice(1..1, [op(41, &[]), positioned(34, &[])]);
    assert!(deep.decode().is_err());

    for result_own in [false, true] {
        let mut fixture = top_level_fixture();
        fixture.signatures[0].result_own = result_own;
        if !result_own {
            fixture.signatures[0].param_owns = vec![true];
            fixture.signatures[0].local_owns = vec![true];
        }
        assert!(fixture.decode().is_err());
    }
}

#[test]
fn v7_rejects_equality_on_aggregates_containing_function_values() {
    for tag in [15, 16, 34] {
        let mut fixture = Fixture::new(
            vec![
                positioned(29, &[4, 0]),
                op(41, &[]),
                positioned(tag, &[]),
                halt(),
            ],
            0,
        );
        fixture.types.push(fn_type(&[], 0));
        fixture.types.push(unary_type(3, 3));
        let error = fixture.decode().unwrap_err();
        assert!(
            error.message.contains("function values"),
            "tag {tag}: {error}"
        );
    }
}

#[test]
fn v7_rejects_cross_region_jumps() {
    let mut fixture = top_level_fixture();
    let function_entry = fixture.function_ranges[0].0;
    fixture.code[6] = op(22, &[function_entry]);
    assert!(fixture.decode().is_err());
}

#[test]
fn old_versions_reject_v7_types_opcodes_and_tail() {
    for version in [V1, V2, V3, V4, V5, V6] {
        let mut fixture = top_level_fixture();
        fixture.version = version;
        let mut with_tail = fixture.bytes();
        with_tail.extend(fixture.function_tail());
        assert!(
            Program::from_bytes(&with_tail).is_err(),
            "V{version} accepted V7 tail"
        );
        let mut typed = top_level_fixture();
        typed.version = version;
        typed.signatures.clear();
        typed.function_ranges.clear();
        typed.code = vec![halt()];
        typed.locals = 0;
        typed.local_types.clear();
        typed.local_owns.clear();
        if version != V1 {
            assert!(typed.decode().is_err(), "V{version} accepted Fn tag");
        }
        typed.types.truncate(3);
        for (tag, operands) in [(60, &[0][..]), (61, &[0, 0][..]), (62, &[3, 0][..])] {
            let mut old = typed.clone();
            old.code = vec![positioned(tag, operands), halt()];
            assert!(old.decode().is_err(), "V{version} accepted opcode {tag}");
        }
    }
}

#[test]
fn v7_requires_complete_well_formed_function_tail() {
    let fixture = top_level_fixture();
    let bytes = fixture.bytes();
    let tail_start = bytes.len() - fixture.function_tail().len();
    for length in [1, 8, 16, 24] {
        assert!(Program::from_bytes(&bytes[..bytes.len() - length]).is_err());
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(Program::from_bytes(&trailing).is_err());

    for (offset, value) in [(0, 99usize), (8, 2)] {
        let mut bad = bytes.clone();
        bad[tail_start + offset..tail_start + offset + 8].copy_from_slice(&word(value));
        assert!(Program::from_bytes(&bad).is_err(), "tail offset {offset}");
    }
    let mut bad_count = bytes;
    bad_count[tail_start + 16] = 0xff;
    assert!(Program::from_bytes(&bad_count).is_err());

    let closure = closure_fixture(false);
    let bytes = closure.bytes();
    let tail_start = bytes.len() - closure.function_tail().len();
    // Function tail: value_type(8), kind(1), capture count(8), then ty/own/slot.
    for (offset, value) in [(8, 2), (16, 99), (17, 99), (25, 2), (33, 2)] {
        let mut bad = bytes.clone();
        if [8, 16, 25, 33].contains(&offset) {
            bad[tail_start + offset] = value as u8;
        } else {
            bad[tail_start + offset..tail_start + offset + 8].copy_from_slice(&word(value));
        }
        assert!(
            Program::from_bytes(&bad).is_err(),
            "capture tail offset {offset}"
        );
    }
}
