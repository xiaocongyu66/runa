use super::format::check_bytecode_size_at;
use super::instruction::put_position;
use super::{MAX_FILE_BYTES, MAX_POSITION_COMPONENT};
use crate::Position;

mod v5_tests;

#[test]
fn bytecode_size_check_handles_limit_and_overflow() {
    assert!(check_bytecode_size_at(MAX_FILE_BYTES, 0).is_ok());
    assert!(check_bytecode_size_at(MAX_FILE_BYTES - 1, 1).is_ok());
    assert!(check_bytecode_size_at(MAX_FILE_BYTES, 1).is_err());
    assert!(check_bytecode_size_at(usize::MAX, 1).is_err());
}

#[test]
fn source_positions_are_bounded_when_encoded() {
    assert!(put_position(&mut Vec::new(), Position { line: 0, column: 1 }).is_err());
    assert!(
        put_position(
            &mut Vec::new(),
            Position {
                line: MAX_POSITION_COMPONENT + 1,
                column: 1
            }
        )
        .is_err()
    );
    assert!(
        put_position(
            &mut Vec::new(),
            Position {
                line: MAX_POSITION_COMPONENT,
                column: MAX_POSITION_COMPONENT
            }
        )
        .is_ok()
    );
}
