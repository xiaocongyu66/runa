use runa::Program;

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
    captures: usize,
}

impl Signature {
    fn new(params: Vec<usize>, result: usize, locals: Vec<usize>) -> Self {
        Self {
            param_owns: vec![false; params.len()],
            result_own: false,
            local_owns: vec![false; locals.len()],
            params,
            result,
            locals,
            value_type: result,
            is_closure: false,
            captures: 0,
        }
    }
}

struct Fixture {
    code: Vec<Vec<u8>>,
    locals: usize,
    region_locals: Vec<usize>,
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
            code,
            locals,
            region_locals: Vec::new(),
            local_types: vec![0; locals],
            local_owns: vec![false; locals],
            signatures: Vec::new(),
            function_ranges: Vec::new(),
            types: vec![vec![0], vec![1], vec![2]],
            records: Vec::new(),
        }
    }

    fn types(&mut self, types: &[usize]) {
        self.types.extend(types.iter().map(|tag| {
            let mut entry = vec![*tag as u8];
            match tag {
                3 | 4 | 6 | 7 | 8 => entry.extend(word(0)),
                5 => {
                    entry.extend(word(0));
                    entry.extend(word(0));
                }
                _ => {}
            }
            entry
        }));
    }

    fn signature(&mut self, signature: Signature) {
        self.signatures.push(signature);
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = b"RUAC".to_vec();
        bytes.push(1); // format major
        bytes.extend(word(0)); // feature bitmask
        bytes.extend(word(self.code.len()));
        bytes.extend(word(0)); // constants
        bytes.extend(word(self.locals));
        bytes.extend(word(self.function_ranges.len()));
        for instruction in &self.code {
            bytes.extend(instruction);
        }
        // functions: id, entry, end, params, locals
        for (index, (entry, end)) in self.function_ranges.iter().enumerate() {
            bytes.extend(word(index));
            bytes.extend(word(*entry));
            bytes.extend(word(*end));
            bytes.extend(word(self.signatures[index].params.len()));
            bytes.extend(word(self.signatures[index].locals.len()));
        }
        // type table
        bytes.extend(word(self.types.len()));
        for ty in &self.types {
            bytes.extend(ty);
        }
        bytes.extend(word(self.records.len()));
        for record in &self.records {
            bytes.extend(record);
        }
        // function signatures: params, result, locals (as type ids)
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
        // main locals (type ids)
        bytes.extend(word(self.local_types.len()));
        for ty in &self.local_types {
            bytes.extend(word(*ty));
        }
        // mutation paths
        bytes.extend(word(0));
        // no entry function
        bytes.push(0);
        // own metadata: local owns, then per signature result/param/local owns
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
        // function metadata: value type, closure flag, capture count
        for signature in &self.signatures {
            bytes.extend(word(signature.value_type));
            bytes.push(u8::from(signature.is_closure));
            bytes.extend(word(signature.captures));
        }
        // region budget summaries: one per region, main first
        let regions = if self.region_locals.is_empty() {
            std::iter::once(self.locals)
                .chain(self.signatures.iter().map(|s| s.locals.len()))
                .collect::<Vec<_>>()
        } else {
            self.region_locals.clone()
        };
        bytes.extend(word(regions.len()));
        for _ in &regions {
            // All-zero summary means unoptimized; the run recomputes it. Only
            // the region count has to be right.
            bytes.extend(word(0));
            bytes.extend(word(0));
            bytes.extend(word(0));
            bytes.extend(word(0));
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

fn own_int_program(suffix: Vec<Vec<u8>>) -> Fixture {
    let mut code = vec![int(7), positioned(55, &[0])];
    code.push(op(4, &[0]));
    code.extend(suffix);
    let mut fixture = Fixture::new(code, 1);
    fixture.local_owns[0] = true;
    fixture
}

#[test]
fn v6_round_trip_preserves_operations_and_ownership() {
    // own Array<Int> at slot 0; own Record at slot 1; read both without moving.
    let code = vec![
        int(4),
        int(5),
        positioned(29, &[4, 2]),
        positioned(55, &[4]),
        op(4, &[0]),
        int(6),
        positioned(30, &[0, 1]),
        positioned(55, &[3]),
        op(4, &[1]),
        int(1),
        positioned(58, &[0]),
        positioned(21, &[]),
        positioned(59, &[1, 0]),
        positioned(21, &[]),
        positioned(57, &[0]),
        op(4, &[2]),
        halt(),
    ];
    let mut fixture = Fixture::new(code.clone(), 3);
    fixture.types(&[4, 3, 6, 7, 8, 5]);
    fixture.local_types = vec![4, 3, 4];
    fixture.local_owns = vec![true, true, true];
    let record = {
        let mut record = word(5); // name length
        record.extend(b"Point");
        record.extend(word(1));
        record.extend(word(1));
        record.extend(b"x");
        record.extend(word(0));
        record
    };
    fixture.records.push(record);
    let bytes = fixture.bytes();
    let program = fixture.decode().unwrap();
    assert_eq!(program.to_bytes().unwrap(), bytes);
}

#[test]
fn ownership_tail_must_be_complete_and_well_formed() {
    let fixture = Fixture::new(vec![halt()], 1);
    let bytes = fixture.bytes();
    // The ownership tail is the last section; truncating it is caught.
    assert!(Program::from_bytes(&bytes[..bytes.len() - 1]).is_err());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(Program::from_bytes(&trailing).is_err());
    // A local-ownership count that disagrees with the local count is caught.
    let mut bad_count = bytes.clone();
    let tail = bad_count.len() - 1;
    bad_count[tail - 8..tail].copy_from_slice(&word(2));
    assert!(Program::from_bytes(&bad_count).is_err());
    // An ownership byte is a boolean, not an arbitrary integer.
    let mut bad_bool = bytes;
    let last = bad_bool.len() - 1;
    bad_bool[last] = 2;
    assert!(Program::from_bytes(&bad_bool).is_err());
}

#[test]
fn v6_requires_complete_well_formed_ownership_tail() {
    let valid = own_int_program(vec![halt()]);
    let bytes = valid.bytes();
    // The final byte is the main ownership byte; removing it is truncation.
    assert!(Program::from_bytes(&bytes[..bytes.len() - 1]).is_err());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(Program::from_bytes(&trailing).is_err());
    let mut bad_count = bytes;
    let tail = valid.bytes().len() - 1;
    bad_count[tail - 8..tail].copy_from_slice(&word(2));
    assert!(Program::from_bytes(&bad_count).is_err());
    let mut bad_bool = valid.bytes();
    let last = bad_bool.len() - 1;
    bad_bool[last] = 2;
    assert!(Program::from_bytes(&bad_bool).is_err());
}

#[test]
fn owned_values_cannot_leak_into_ordinary_operations() {
    let invalid = [
        vec![positioned(56, &[0]), halt()], // ordinary Load is tag 3, separately below
        vec![op(41, &[]), halt()],          // Dup
        vec![positioned(21, &[]), halt()],  // Print
        vec![positioned(5, &[]), halt()],   // Neg
        vec![positioned(15, &[]), positioned(15, &[]), halt()],
        vec![positioned(34, &[]), positioned(34, &[]), halt()],
        vec![positioned(53, &[]), halt()],     // Pop
        vec![positioned(29, &[3, 1]), halt()], // owned Array element
        vec![positioned(31, &[]), halt()],     // ArrayLen
        vec![positioned(51, &[]), halt()],     // OptionIsSome
        vec![positioned(4, &[1]), halt()],     // Store owned in borrowed local
    ];
    for suffix in invalid {
        let mut fixture = own_int_program(suffix);
        fixture.types(&[3]);
        fixture.locals = 2;
        fixture.local_types.push(0);
        fixture.local_owns.push(false);
        assert!(fixture.decode().is_err(), "accepted {:?}", fixture.code);
    }
    assert!(own_int_program(vec![op(3, &[0]), halt()]).decode().is_err());
    assert!(
        own_int_program(vec![positioned(8, &[]), halt()])
            .decode()
            .is_err()
    );
}

#[test]
fn store_and_move_rules_are_enforced() {
    let valid = own_int_program(vec![positioned(56, &[0]), positioned(57, &[0])]);
    // The clone above follows a move and is invalid, not a successful clone.
    assert!(valid.decode().is_err());
    let mut plain = Fixture::new(vec![int(1), positioned(55, &[0]), op(4, &[0]), halt()], 1);
    assert!(plain.decode().is_err());
    plain.local_owns[0] = true;
    assert!(plain.decode().is_ok());

    let moved = own_int_program(vec![positioned(56, &[0]), positioned(56, &[0]), halt()]);
    assert!(moved.decode().is_err());
    let cloned = own_int_program(vec![
        positioned(57, &[0]),
        positioned(56, &[0]),
        positioned(21, &[]),
        positioned(56, &[0]),
        positioned(21, &[]),
        halt(),
    ]);
    // Cloning leaves the source usable; two separate moves of that source are not.
    assert!(cloned.decode().is_err());
    let mut clone_then_one_move = own_int_program(vec![
        positioned(57, &[0]),
        op(4, &[1]),
        positioned(56, &[0]),
        op(4, &[1]),
        halt(),
    ]);
    clone_then_one_move.locals = 2;
    clone_then_one_move.local_types.push(0);
    clone_then_one_move.local_owns.push(true);
    clone_then_one_move.decode().unwrap();
    let borrowed = own_int_program(vec![positioned(56, &[0]), positioned(21, &[]), halt()]);
    let mut borrowed = borrowed;
    borrowed.local_owns[0] = false;
    assert!(borrowed.decode().is_err());
}

#[test]
fn ownership_reads_check_slots_types_indices_and_fields() {
    let cases = [
        own_int_program(vec![int(0), positioned(58, &[0]), halt()]),
        own_int_program(vec![positioned(59, &[0, 0]), halt()]),
        own_int_program(vec![positioned(59, &[1, 0]), halt()]),
    ];
    for fixture in cases {
        assert!(fixture.decode().is_err());
    }
    let mut field_oob = own_int_program(vec![positioned(59, &[0, 0]), halt()]);
    field_oob.types(&[4]);
    field_oob.local_types[0] = 3;
    field_oob.records.push({
        let mut record = word(1);
        record.extend(b"R");
        record.extend(word(0));
        record
    });
    assert!(field_oob.decode().is_err());

    let mut bad_new = own_int_program(vec![halt()]);
    bad_new.code = vec![int(1), positioned(55, &[99]), halt()];
    assert!(bad_new.decode().is_err());
}

fn call_fixture(
    callee_param_own: bool,
    callee_result_own: bool,
    arg_owned: bool,
    return_owned: bool,
) -> Fixture {
    let mut main = vec![int(1)];
    if arg_owned {
        main.push(positioned(55, &[0]));
    }
    main.push(positioned(26, &[0, 1]));
    main.push(op(4, &[1]));
    main.push(halt());
    let mut body = if return_owned {
        vec![positioned(56, &[0])]
    } else {
        vec![positioned(57, &[0]), positioned(53, &[]), op(3, &[0])]
    };
    // For the non-owned return, read the own parameter is illegal; use a constant instead.
    if !return_owned {
        body = vec![int(2)];
    }
    body.push(vec![27]);
    let mut callee = Signature::new(vec![0], 0, vec![0]);
    callee.param_owns = vec![callee_param_own];
    callee.result_own = callee_result_own;
    callee.local_owns = vec![true];
    let entry = main.len();
    let end = entry + body.len();
    let mut fixture = Fixture::new([main, body].concat(), 2);
    fixture.function_ranges.push((entry, end));
    fixture.local_types = vec![0, 0];
    fixture.local_owns = vec![false, true];
    fixture.signature(callee);
    fixture
}

#[test]
fn call_and_return_ownership_must_match_signatures() {
    call_fixture(true, true, true, true).decode().unwrap();
    assert!(call_fixture(true, true, false, true).decode().is_err());
    assert!(call_fixture(false, true, true, true).decode().is_err());
    assert!(call_fixture(true, false, true, false).decode().is_err());
    assert!(call_fixture(false, false, true, false).decode().is_err());
    let mut wrong_argc = call_fixture(true, true, true, true);
    wrong_argc.code[2] = positioned(26, &[0, 0]);
    assert!(wrong_argc.decode().is_err());
    let mut wrong_type = call_fixture(true, true, true, true);
    wrong_type.code[0] = vec![1, 0];
    assert!(wrong_type.decode().is_err());
    let mut bad_return = call_fixture(true, true, true, true);
    let return_index = bad_return.code.len() - 2;
    bad_return.code[return_index] = int(2);
    assert!(bad_return.decode().is_err());
}

#[test]
fn moved_paths_merge_conservatively_but_branch_scopes_are_independent() {
    // One branch moves slot 0; the other leaves it initialized.
    let bad = own_int_program(vec![
        vec![1, 0],
        positioned(23, &[6]),
        positioned(56, &[0]),
        op(4, &[1]),
        op(22, &[6]),
        op(22, &[6]),
        positioned(57, &[0]),
        halt(),
    ]);
    assert!(bad.decode().is_err());

    // Each branch creates and consumes its own value; the merge is clean.
    let good = own_int_program(vec![
        vec![1, 0],
        positioned(23, &[8]),
        int(2),
        positioned(55, &[0]),
        op(4, &[0]),
        positioned(56, &[0]),
        op(4, &[1]),
        op(22, &[13]),
        int(3),
        positioned(55, &[0]),
        op(4, &[0]),
        positioned(57, &[0]),
        op(4, &[1]),
        halt(),
    ]);
    // Remove the original initialization from the prefix for this branch test.
    let mut fixture = good;
    fixture.code.drain(0..3);
    fixture.locals = 2;
    fixture.local_types.push(0);
    fixture.local_owns.push(true);
    fixture.decode().unwrap();
}

#[test]
fn loop_body_store_reinitializes_own_local_each_iteration() {
    let fixture = own_int_program(vec![
        vec![1, 0],
        positioned(23, &[8]),
        int(9),
        positioned(55, &[0]),
        op(4, &[0]),
        positioned(56, &[0]),
        op(4, &[1]),
        op(22, &[2]),
        halt(),
    ]);
    // The body declares the local after the header, then stores it afresh each round.
    let mut fixture = fixture;
    fixture.code.drain(0..3);
    fixture.locals = 2;
    fixture.local_types.push(0);
    fixture.local_owns.push(true);
    fixture.decode().unwrap();
}

#[test]
fn drop_slot_is_idempotent_after_move_and_blocks_further_reads() {
    let mut fixture = own_int_program(vec![
        positioned(56, &[0]),
        op(4, &[1]),
        positioned(54, &[0]),
        positioned(54, &[0]),
        halt(),
    ]);
    fixture.locals = 2;
    fixture.local_types.push(0);
    fixture.local_owns.push(true);
    fixture.decode().unwrap();
    for suffix in [
        vec![positioned(57, &[0]), halt()],
        vec![op(3, &[0]), halt()],
        vec![int(1), positioned(55, &[0]), op(4, &[0]), halt()],
    ] {
        let mut fixture = own_int_program(vec![
            positioned(56, &[0]),
            op(4, &[1]),
            positioned(54, &[0]),
        ]);
        fixture.locals = 2;
        fixture.local_types.push(0);
        fixture.local_owns.push(true);
        fixture.code.extend(suffix);
        assert!(fixture.decode().is_err());
    }
}

#[test]
fn v6_signature_ownership_tail_lengths_and_booleans_are_checked() {
    let valid = call_fixture(true, true, true, true);
    let bytes = valid.bytes();
    // Main owns (9 bytes), then result_own (1), param count (8), param bool,
    // local count (8), local bool.
    for (offset, replacement) in [(-18, 2usize), (-9, 2)] {
        let mut bad = bytes.clone();
        let start = bad.len() as isize + offset;
        bad[start as usize..start as usize + 8].copy_from_slice(&word(replacement));
        assert!(
            Program::from_bytes(&bad).is_err(),
            "accepted length at {offset}"
        );
    }
    for offset in [-19, -10, -1] {
        let mut bad = bytes.clone();
        let index = bad.len() as isize + offset;
        bad[index as usize] = 2;
        assert!(
            Program::from_bytes(&bad).is_err(),
            "accepted bool at {offset}"
        );
    }
    assert!(Program::from_bytes(&bytes[..bytes.len() - 2]).is_err());
}

#[test]
fn owned_record_fields_cannot_be_used_as_aggregate_members() {
    let code = vec![
        int(1),
        positioned(55, &[0]),
        int(2),
        positioned(30, &[0, 2]),
        halt(),
    ];
    let mut fixture = Fixture::new(code, 0);
    fixture.types(&[4]);
    fixture.records.push({
        let mut record = word(1);
        record.extend(b"R");
        record.extend(word(1));
        record.extend(word(1));
        record.extend(b"x");
        record.extend(word(0));
        record
    });
    assert!(fixture.decode().is_err());
}

fn reference_fixture(code: Vec<Vec<u8>>) -> Fixture {
    let mut fixture = Fixture::new(code, 0);
    fixture.types(&[6]); // Ref<Int>
    let mut result = vec![5];
    result.extend(word(0)); // Ok: Int
    result.extend(word(2)); // Err: String
    fixture.types.push(result);
    fixture
}

#[test]
fn reference_construction_and_set_consume_owned_pointees() {
    reference_fixture(vec![
        int(1),
        positioned(55, &[0]),
        positioned(46, &[3]),
        positioned(53, &[]),
        halt(),
    ])
    .decode()
    .unwrap();

    reference_fixture(vec![
        int(1),
        positioned(46, &[3]),
        int(2),
        positioned(55, &[0]),
        positioned(48, &[4]),
        positioned(53, &[]),
        halt(),
    ])
    .decode()
    .unwrap();
}

#[test]
fn reference_owned_operands_still_require_matching_types_and_borrowed_receiver() {
    // Owned Bool is not an Int pointee for RefNew.
    assert!(
        reference_fixture(vec![
            vec![1, 0],
            positioned(55, &[1]),
            positioned(46, &[3]),
            halt(),
        ])
        .decode()
        .is_err()
    );

    // Owned Bool is not the Int value expected by RefSet.
    assert!(
        reference_fixture(vec![
            int(1),
            positioned(46, &[3]),
            vec![1, 0],
            positioned(55, &[1]),
            positioned(48, &[4]),
            halt(),
        ])
        .decode()
        .is_err()
    );

    // The value may be owned, but an owned Ref receiver is still rejected.
    assert!(
        reference_fixture(vec![
            int(1),
            positioned(46, &[3]),
            positioned(55, &[3]),
            int(2),
            positioned(48, &[4]),
            halt(),
        ])
        .decode()
        .is_err()
    );
}

#[test]
fn explicit_drop_of_initialized_own_local_blocks_all_later_access() {
    own_int_program(vec![positioned(54, &[0]), positioned(54, &[0]), halt()])
        .decode()
        .unwrap();

    for suffix in [
        vec![op(3, &[0]), halt()],
        vec![positioned(56, &[0]), halt()],
        vec![positioned(57, &[0]), halt()],
        vec![int(0), positioned(58, &[0]), halt()],
        vec![positioned(59, &[0, 0]), halt()],
        vec![int(1), positioned(55, &[0]), op(4, &[0]), halt()],
    ] {
        let mut fixture = own_int_program(vec![positioned(54, &[0])]);
        fixture.code.extend(suffix);
        assert!(fixture.decode().is_err());
    }
}
