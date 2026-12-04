use super::format::{Decoder, format_error, put_usize};
use super::{MAX_ITEMS, MAX_POSITION_COMPONENT, V1, V2, V3, V4, V5, V6, V7, V8};
use crate::{Error, Position, vm::Instruction};

pub(super) fn put_position(output: &mut Vec<u8>, position: Position) -> Result<(), Error> {
    if position.line == 0
        || position.column == 0
        || position.line > MAX_POSITION_COMPONENT
        || position.column > MAX_POSITION_COMPONENT
    {
        return Err(format_error("invalid bytecode source position"));
    }
    put_usize(output, position.line)?;
    put_usize(output, position.column)
}

pub(super) fn put_instruction(output: &mut Vec<u8>, instruction: Instruction) -> Result<(), Error> {
    macro_rules! index {
        ($value:expr) => {
            put_usize(output, $value)?
        };
    }
    macro_rules! pos {
        ($value:expr) => {
            put_position(output, $value)?
        };
    }
    match instruction {
        Instruction::Int(value) => {
            output.push(0);
            output.extend_from_slice(&value.to_le_bytes());
        }
        Instruction::Bool(value) => {
            output.extend_from_slice(&[1, u8::from(value)]);
        }
        Instruction::Str(value) => {
            output.push(2);
            index!(value);
        }
        Instruction::Load(value) => {
            output.push(3);
            index!(value);
        }
        Instruction::Store(value) => {
            output.push(4);
            index!(value);
        }
        Instruction::Neg(p) => {
            output.push(5);
            pos!(p);
        }
        Instruction::Not(p) => {
            output.push(6);
            pos!(p);
        }
        Instruction::AssertBool(p) => {
            output.push(7);
            pos!(p);
        }
        Instruction::Add(p) => {
            output.push(8);
            pos!(p);
        }
        Instruction::AddLocalsTo(a, b, c, p) => {
            output.push(9);
            index!(a);
            index!(b);
            index!(c);
            pos!(p);
        }
        Instruction::AddLocalImmediateTo(a, b, value, p) => {
            output.push(10);
            index!(a);
            index!(b);
            output.extend_from_slice(&value.to_le_bytes());
            pos!(p);
        }
        Instruction::Sub(p) => {
            output.push(11);
            pos!(p);
        }
        Instruction::Mul(p) => {
            output.push(12);
            pos!(p);
        }
        Instruction::Div(p) => {
            output.push(13);
            pos!(p);
        }
        Instruction::Mod(p) => {
            output.push(14);
            pos!(p);
        }
        Instruction::Eq(p) => {
            output.push(15);
            pos!(p);
        }
        Instruction::Ne(p) => {
            output.push(16);
            pos!(p);
        }
        Instruction::Lt(p) => {
            output.push(17);
            pos!(p);
        }
        Instruction::Le(p) => {
            output.push(18);
            pos!(p);
        }
        Instruction::Gt(p) => {
            output.push(19);
            pos!(p);
        }
        Instruction::Ge(p) => {
            output.push(20);
            pos!(p);
        }
        Instruction::Print(p) => {
            output.push(21);
            pos!(p);
        }
        Instruction::Jump(a) => {
            output.push(22);
            index!(a);
        }
        Instruction::JumpIfFalse(a, p) => {
            output.push(23);
            index!(a);
            pos!(p);
        }
        Instruction::JumpIfFalseKeep(a, p) => {
            output.push(24);
            index!(a);
            pos!(p);
        }
        Instruction::JumpIfTrueKeep(a, p) => {
            output.push(25);
            index!(a);
            pos!(p);
        }
        Instruction::Call(a, b, p) => {
            output.push(26);
            index!(a);
            index!(b);
            pos!(p);
        }
        Instruction::Return => output.push(27),
        Instruction::Halt => output.push(28),
        Instruction::ArrayNew(type_id, count, p) => {
            output.push(29);
            index!(type_id);
            index!(count);
            pos!(p);
        }
        Instruction::RecordNew(record_id, count, p) => {
            output.push(30);
            index!(record_id);
            index!(count);
            pos!(p);
        }
        Instruction::ArrayLen(p) => {
            output.push(31);
            pos!(p);
        }
        Instruction::ArrayGet(p) => {
            output.push(32);
            pos!(p);
        }
        Instruction::RecordGet(record_id, field, p) => {
            output.push(33);
            index!(record_id);
            index!(field);
            pos!(p);
        }
        Instruction::DeepEq(p) => {
            output.push(34);
            pos!(p);
        }
        Instruction::NativeLength(p) => {
            output.push(37);
            pos!(p);
        }
        Instruction::NativeSlice(type_id, p) => {
            output.push(38);
            index!(type_id);
            pos!(p);
        }
        Instruction::NativeJoin(p) => {
            output.push(39);
            pos!(p);
        }
        Instruction::NativeSplit(type_id, p) => {
            output.push(40);
            index!(type_id);
            pos!(p);
        }
        Instruction::Dup => output.push(41),
        Instruction::ResultNew(type_id, is_err, p) => {
            output.push(42);
            index!(type_id);
            output.push(u8::from(is_err));
            pos!(p);
        }
        Instruction::ResultIsOk(p) => {
            output.push(43);
            pos!(p);
        }
        Instruction::ResultPayload(type_id, is_err, p) => {
            output.push(44);
            index!(type_id);
            output.push(u8::from(is_err));
            pos!(p);
        }
        Instruction::Mutate(slot, indices, field_path, path_len, p) => {
            output.push(36);
            index!(slot);
            index!(indices);
            output.extend_from_slice(&field_path.to_le_bytes());
            index!(path_len);
            pos!(p);
        }
        Instruction::MutatePath(slot, indices, path_id, path_len, p) => {
            output.push(45);
            index!(slot);
            index!(indices);
            index!(path_id);
            index!(path_len);
            pos!(p);
        }
        Instruction::RefNew(result_type, p) => {
            output.push(46);
            index!(result_type);
            pos!(p);
        }
        Instruction::RefGet(result_type, p) => {
            output.push(47);
            index!(result_type);
            pos!(p);
        }
        Instruction::RefSet(result_type, p) => {
            output.push(48);
            index!(result_type);
            pos!(p);
        }
        Instruction::WeakDowngrade(result_type, p) => {
            output.push(49);
            index!(result_type);
            pos!(p);
        }
        Instruction::WeakUpgrade(result_type, p) => {
            output.push(50);
            index!(result_type);
            pos!(p);
        }
        Instruction::OptionIsSome(p) => {
            output.push(51);
            pos!(p);
        }
        Instruction::OptionPayload(option_type, p) => {
            output.push(52);
            index!(option_type);
            pos!(p);
        }
        Instruction::Pop(p) => {
            output.push(53);
            pos!(p);
        }
        Instruction::DropSlot(slot, p) => {
            output.push(54);
            index!(slot);
            pos!(p);
        }
        Instruction::OwnNew(type_id, p) => {
            output.push(55);
            index!(type_id);
            pos!(p);
        }
        Instruction::OwnMove(slot, p) => {
            output.push(56);
            index!(slot);
            pos!(p);
        }
        Instruction::OwnClone(slot, p) => {
            output.push(57);
            index!(slot);
            pos!(p);
        }
        Instruction::OwnIndex(slot, p) => {
            output.push(58);
            index!(slot);
            pos!(p);
        }
        Instruction::OwnField(slot, field, p) => {
            output.push(59);
            index!(slot);
            index!(field);
            pos!(p);
        }
        Instruction::FunctionRef(template, p) => {
            output.push(60);
            index!(template);
            pos!(p);
        }
        Instruction::MakeClosure(template, count, own, p) => {
            output.push(61);
            index!(template);
            index!(count);
            output.push(u8::from(own));
            pos!(p);
        }
        Instruction::CallIndirect(type_id, argc, p) => {
            output.push(62);
            index!(type_id);
            index!(argc);
            pos!(p);
        }
        Instruction::EnterScope(scope_id, local_base, local_slots, p) => {
            output.push(63);
            index!(scope_id);
            index!(local_base);
            index!(local_slots);
            pos!(p);
        }
        Instruction::ExitScope(scope_id, p) => {
            output.push(64);
            index!(scope_id);
            pos!(p);
        }
        Instruction::UnwindScopes(target_depth, p) => {
            output.push(65);
            index!(target_depth);
            pos!(p);
        }
    }
    Ok(())
}

pub(super) fn read_instruction(
    input: &mut Decoder<'_>,
    version: u16,
) -> Result<Instruction, Error> {
    macro_rules! idx {
        () => {
            input.usize()?
        };
    }
    macro_rules! pos {
        () => {
            input.position()?
        };
    }
    let tag = input.u8()?;
    if version == V1 && tag > 28 {
        return Err(format_error("V1 bytecode contains a V2 opcode"));
    }
    if version == V2 && tag > 40 {
        return Err(format_error("V2 bytecode contains a V3 opcode"));
    }
    if version == V3 && tag > 44 {
        return Err(format_error("V3 bytecode contains a V4 opcode"));
    }
    if version < V5 && tag > 45 {
        return Err(format_error("bytecode version cannot contain V5 opcode"));
    }
    if version < V6 && tag > 54 {
        return Err(format_error("bytecode version cannot contain V6 opcode"));
    }
    if version < V7 && tag > 59 {
        return Err(format_error("bytecode version cannot contain V7 opcode"));
    }
    if version < V8 && tag > 62 {
        return Err(format_error("bytecode version cannot contain V8 opcode"));
    }
    Ok(match tag {
        0 => Instruction::Int(i64::from_le_bytes(input.take(8)?.try_into().unwrap())),
        1 => match input.u8()? {
            0 => Instruction::Bool(false),
            1 => Instruction::Bool(true),
            _ => return Err(format_error("invalid bytecode boolean")),
        },
        2 => Instruction::Str(idx!()),
        3 => Instruction::Load(idx!()),
        4 => Instruction::Store(idx!()),
        5 => Instruction::Neg(pos!()),
        6 => Instruction::Not(pos!()),
        7 => Instruction::AssertBool(pos!()),
        8 => Instruction::Add(pos!()),
        9 => Instruction::AddLocalsTo(idx!(), idx!(), idx!(), pos!()),
        10 => Instruction::AddLocalImmediateTo(
            idx!(),
            idx!(),
            i64::from_le_bytes(input.take(8)?.try_into().unwrap()),
            pos!(),
        ),
        11 => Instruction::Sub(pos!()),
        12 => Instruction::Mul(pos!()),
        13 => Instruction::Div(pos!()),
        14 => Instruction::Mod(pos!()),
        15 => Instruction::Eq(pos!()),
        16 => Instruction::Ne(pos!()),
        17 => Instruction::Lt(pos!()),
        18 => Instruction::Le(pos!()),
        19 => Instruction::Gt(pos!()),
        20 => Instruction::Ge(pos!()),
        21 => Instruction::Print(pos!()),
        22 => Instruction::Jump(idx!()),
        23 => Instruction::JumpIfFalse(idx!(), pos!()),
        24 => Instruction::JumpIfFalseKeep(idx!(), pos!()),
        25 => Instruction::JumpIfTrueKeep(idx!(), pos!()),
        26 => Instruction::Call(idx!(), idx!(), pos!()),
        27 => Instruction::Return,
        28 => Instruction::Halt,
        29 => Instruction::ArrayNew(idx!(), idx!(), pos!()),
        30 => Instruction::RecordNew(idx!(), idx!(), pos!()),
        31 => Instruction::ArrayLen(pos!()),
        32 => Instruction::ArrayGet(pos!()),
        33 => Instruction::RecordGet(idx!(), idx!(), pos!()),
        34 => Instruction::DeepEq(pos!()),
        37 => Instruction::NativeLength(pos!()),
        38 => Instruction::NativeSlice(idx!(), pos!()),
        39 => Instruction::NativeJoin(pos!()),
        40 => Instruction::NativeSplit(idx!(), pos!()),
        41 => Instruction::Dup,
        42 => {
            let type_id = idx!();
            let is_err = match input.u8()? {
                0 => false,
                1 => true,
                _ => return Err(format_error("invalid Result constructor tag")),
            };
            Instruction::ResultNew(type_id, is_err, pos!())
        }
        43 => Instruction::ResultIsOk(pos!()),
        44 => {
            let type_id = idx!();
            let is_err = match input.u8()? {
                0 => false,
                1 => true,
                _ => return Err(format_error("invalid Result payload tag")),
            };
            Instruction::ResultPayload(type_id, is_err, pos!())
        }
        36 => {
            if version == V1 {
                return Err(format_error("V1 bytecode contains a V2 opcode"));
            }
            let slot = idx!();
            let indices = idx!();
            let path = u64::from_le_bytes(
                input
                    .take(8)?
                    .try_into()
                    .map_err(|_| format_error("invalid mutation path"))?,
            );
            let path_len = idx!();
            if path_len == 0 || path_len > 15 || indices > path_len {
                return Err(format_error("invalid mutation path metadata"));
            }
            Instruction::Mutate(slot, indices, path, path_len, pos!())
        }
        46 => Instruction::RefNew(idx!(), pos!()),
        47 => Instruction::RefGet(idx!(), pos!()),
        48 => Instruction::RefSet(idx!(), pos!()),
        49 => Instruction::WeakDowngrade(idx!(), pos!()),
        50 => Instruction::WeakUpgrade(idx!(), pos!()),
        51 => Instruction::OptionIsSome(pos!()),
        52 => Instruction::OptionPayload(idx!(), pos!()),
        53 => Instruction::Pop(pos!()),
        54 => Instruction::DropSlot(idx!(), pos!()),
        55 => Instruction::OwnNew(idx!(), pos!()),
        56 => Instruction::OwnMove(idx!(), pos!()),
        57 => Instruction::OwnClone(idx!(), pos!()),
        58 => Instruction::OwnIndex(idx!(), pos!()),
        59 => Instruction::OwnField(idx!(), idx!(), pos!()),
        60 => Instruction::FunctionRef(idx!(), pos!()),
        61 => {
            let template = idx!();
            let count = idx!();
            let own = match input.u8()? {
                0 => false,
                1 => true,
                _ => return Err(format_error("invalid closure ownership boolean")),
            };
            Instruction::MakeClosure(template, count, own, pos!())
        }
        62 => Instruction::CallIndirect(idx!(), idx!(), pos!()),
        63 => Instruction::EnterScope(idx!(), idx!(), idx!(), pos!()),
        64 => Instruction::ExitScope(idx!(), pos!()),
        65 => Instruction::UnwindScopes(idx!(), pos!()),
        45 => {
            if !matches!(version, V4 | V5 | V6 | V7 | V8) {
                return Err(format_error("bytecode version cannot contain V4 opcode"));
            }
            let slot = idx!();
            let indices = idx!();
            let path_id = idx!();
            let path_len = idx!();
            if path_len == 0 || path_len > MAX_ITEMS || indices > path_len {
                return Err(format_error("invalid extended mutation path metadata"));
            }
            Instruction::MutatePath(slot, indices, path_id, path_len, pos!())
        }
        _ => return Err(format_error("unknown bytecode opcode")),
    })
}
