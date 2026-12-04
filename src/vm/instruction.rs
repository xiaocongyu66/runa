use crate::Position;

#[derive(Clone, Copy, Debug)]
pub enum Instruction<P = Position> {
    Int(i64),
    Bool(bool),
    Str(usize),
    Load(usize),
    Store(usize),
    Neg(P),
    Not(P),
    AssertBool(P),
    Add(P),
    AddLocalsTo(usize, usize, usize, P),
    AddLocalImmediateTo(usize, usize, i64, P),
    Sub(P),
    Mul(P),
    Div(P),
    Mod(P),
    Eq(P),
    Ne(P),
    Lt(P),
    Le(P),
    Gt(P),
    Ge(P),
    Print(P),
    Jump(usize),
    JumpIfFalse(usize, P),
    JumpIfFalseKeep(usize, P),
    JumpIfTrueKeep(usize, P),
    Call(usize, usize, P),
    ArrayNew(usize, usize, P),
    RecordNew(usize, usize, P),
    ArrayLen(P),
    ArrayGet(P),
    RecordGet(usize, usize, P),
    DeepEq(P),
    NativeLength(P),
    NativeSlice(usize, P),
    NativeJoin(P),
    NativeSplit(usize, P),
    Mutate(usize, usize, u64, usize, P),
    MutatePath(usize, usize, usize, usize, P),
    Dup,
    ResultNew(usize, bool, P),
    ResultIsOk(P),
    ResultPayload(usize, bool, P),
    RefNew(usize, P),
    RefGet(usize, P),
    RefSet(usize, P),
    WeakDowngrade(usize, P),
    WeakUpgrade(usize, P),
    OptionIsSome(P),
    OptionPayload(usize, P),
    Pop(P),
    DropSlot(usize, P),
    OwnNew(usize, P),
    OwnMove(usize, P),
    OwnClone(usize, P),
    OwnIndex(usize, P),
    OwnField(usize, usize, P),
    FunctionRef(usize, P),
    MakeClosure(usize, usize, bool, P),
    CallIndirect(usize, usize, P),
    EnterScope(usize, usize, usize, P),
    ExitScope(usize, P),
    UnwindScopes(usize, P),
    Return,
    Halt,
}

fn default_position() -> Position {
    Position { line: 1, column: 1 }
}

pub(crate) fn split_instruction(instruction: Instruction<Position>) -> (Instruction<()>, Position) {
    match instruction {
        Instruction::Int(value) => (Instruction::Int(value), default_position()),
        Instruction::Bool(value) => (Instruction::Bool(value), default_position()),
        Instruction::Str(index) => (Instruction::Str(index), default_position()),
        Instruction::Load(slot) => (Instruction::Load(slot), default_position()),
        Instruction::Store(slot) => (Instruction::Store(slot), default_position()),
        Instruction::Neg(p) => (Instruction::Neg(()), p),
        Instruction::Not(p) => (Instruction::Not(()), p),
        Instruction::AssertBool(p) => (Instruction::AssertBool(()), p),
        Instruction::Add(p) => (Instruction::Add(()), p),
        Instruction::AddLocalsTo(dst, a, b, p) => (Instruction::AddLocalsTo(dst, a, b, ()), p),
        Instruction::AddLocalImmediateTo(dst, src, immediate, p) => {
            (Instruction::AddLocalImmediateTo(dst, src, immediate, ()), p)
        }
        Instruction::Sub(p) => (Instruction::Sub(()), p),
        Instruction::Mul(p) => (Instruction::Mul(()), p),
        Instruction::Div(p) => (Instruction::Div(()), p),
        Instruction::Mod(p) => (Instruction::Mod(()), p),
        Instruction::Eq(p) => (Instruction::Eq(()), p),
        Instruction::Ne(p) => (Instruction::Ne(()), p),
        Instruction::Lt(p) => (Instruction::Lt(()), p),
        Instruction::Le(p) => (Instruction::Le(()), p),
        Instruction::Gt(p) => (Instruction::Gt(()), p),
        Instruction::Ge(p) => (Instruction::Ge(()), p),
        Instruction::Print(p) => (Instruction::Print(()), p),
        Instruction::Jump(target) => (Instruction::Jump(target), default_position()),
        Instruction::JumpIfFalse(target, p) => (Instruction::JumpIfFalse(target, ()), p),
        Instruction::JumpIfFalseKeep(target, p) => (Instruction::JumpIfFalseKeep(target, ()), p),
        Instruction::JumpIfTrueKeep(target, p) => (Instruction::JumpIfTrueKeep(target, ()), p),
        Instruction::Call(function, argc, p) => (Instruction::Call(function, argc, ()), p),
        Instruction::ArrayNew(type_id, count, p) => (Instruction::ArrayNew(type_id, count, ()), p),
        Instruction::RecordNew(record_id, count, p) => {
            (Instruction::RecordNew(record_id, count, ()), p)
        }
        Instruction::ArrayLen(p) => (Instruction::ArrayLen(()), p),
        Instruction::ArrayGet(p) => (Instruction::ArrayGet(()), p),
        Instruction::RecordGet(record_id, field, p) => {
            (Instruction::RecordGet(record_id, field, ()), p)
        }
        Instruction::DeepEq(p) => (Instruction::DeepEq(()), p),
        Instruction::NativeLength(p) => (Instruction::NativeLength(()), p),
        Instruction::NativeSlice(type_id, p) => (Instruction::NativeSlice(type_id, ()), p),
        Instruction::NativeJoin(p) => (Instruction::NativeJoin(()), p),
        Instruction::NativeSplit(type_id, p) => (Instruction::NativeSplit(type_id, ()), p),
        Instruction::Mutate(slot, indices, path, path_len, p) => {
            (Instruction::Mutate(slot, indices, path, path_len, ()), p)
        }
        Instruction::MutatePath(slot, indices, path_id, path_len, p) => (
            Instruction::MutatePath(slot, indices, path_id, path_len, ()),
            p,
        ),
        Instruction::Dup => (Instruction::Dup, default_position()),
        Instruction::ResultNew(type_id, is_err, p) => {
            (Instruction::ResultNew(type_id, is_err, ()), p)
        }
        Instruction::ResultIsOk(p) => (Instruction::ResultIsOk(()), p),
        Instruction::ResultPayload(type_id, is_err, p) => {
            (Instruction::ResultPayload(type_id, is_err, ()), p)
        }
        Instruction::RefNew(result_type, p) => (Instruction::RefNew(result_type, ()), p),
        Instruction::RefGet(result_type, p) => (Instruction::RefGet(result_type, ()), p),
        Instruction::RefSet(result_type, p) => (Instruction::RefSet(result_type, ()), p),
        Instruction::WeakDowngrade(result_type, p) => {
            (Instruction::WeakDowngrade(result_type, ()), p)
        }
        Instruction::WeakUpgrade(result_type, p) => (Instruction::WeakUpgrade(result_type, ()), p),
        Instruction::OptionIsSome(p) => (Instruction::OptionIsSome(()), p),
        Instruction::OptionPayload(option_type, p) => {
            (Instruction::OptionPayload(option_type, ()), p)
        }
        Instruction::Pop(p) => (Instruction::Pop(()), p),
        Instruction::DropSlot(slot, p) => (Instruction::DropSlot(slot, ()), p),
        Instruction::OwnNew(type_id, p) => (Instruction::OwnNew(type_id, ()), p),
        Instruction::OwnMove(slot, p) => (Instruction::OwnMove(slot, ()), p),
        Instruction::OwnClone(slot, p) => (Instruction::OwnClone(slot, ()), p),
        Instruction::OwnIndex(slot, p) => (Instruction::OwnIndex(slot, ()), p),
        Instruction::OwnField(slot, field, p) => (Instruction::OwnField(slot, field, ()), p),
        Instruction::FunctionRef(template, p) => (Instruction::FunctionRef(template, ()), p),
        Instruction::MakeClosure(template, count, own, p) => {
            (Instruction::MakeClosure(template, count, own, ()), p)
        }
        Instruction::CallIndirect(type_id, argc, p) => {
            (Instruction::CallIndirect(type_id, argc, ()), p)
        }
        Instruction::EnterScope(scope_id, local_base, local_slots, p) => (
            Instruction::EnterScope(scope_id, local_base, local_slots, ()),
            p,
        ),
        Instruction::ExitScope(scope_id, p) => (Instruction::ExitScope(scope_id, ()), p),
        Instruction::UnwindScopes(target_depth, p) => {
            (Instruction::UnwindScopes(target_depth, ()), p)
        }
        Instruction::Return => (Instruction::Return, default_position()),
        Instruction::Halt => (Instruction::Halt, default_position()),
    }
}

pub(crate) fn attach_position(
    instruction: Instruction<()>,
    position: Position,
) -> Instruction<Position> {
    match instruction {
        Instruction::Int(value) => Instruction::Int(value),
        Instruction::Bool(value) => Instruction::Bool(value),
        Instruction::Str(index) => Instruction::Str(index),
        Instruction::Load(slot) => Instruction::Load(slot),
        Instruction::Store(slot) => Instruction::Store(slot),
        Instruction::Neg(()) => Instruction::Neg(position),
        Instruction::Not(()) => Instruction::Not(position),
        Instruction::AssertBool(()) => Instruction::AssertBool(position),
        Instruction::Add(()) => Instruction::Add(position),
        Instruction::AddLocalsTo(dst, a, b, ()) => Instruction::AddLocalsTo(dst, a, b, position),
        Instruction::AddLocalImmediateTo(dst, src, immediate, ()) => {
            Instruction::AddLocalImmediateTo(dst, src, immediate, position)
        }
        Instruction::Sub(()) => Instruction::Sub(position),
        Instruction::Mul(()) => Instruction::Mul(position),
        Instruction::Div(()) => Instruction::Div(position),
        Instruction::Mod(()) => Instruction::Mod(position),
        Instruction::Eq(()) => Instruction::Eq(position),
        Instruction::Ne(()) => Instruction::Ne(position),
        Instruction::Lt(()) => Instruction::Lt(position),
        Instruction::Le(()) => Instruction::Le(position),
        Instruction::Gt(()) => Instruction::Gt(position),
        Instruction::Ge(()) => Instruction::Ge(position),
        Instruction::Print(()) => Instruction::Print(position),
        Instruction::Jump(target) => Instruction::Jump(target),
        Instruction::JumpIfFalse(target, ()) => Instruction::JumpIfFalse(target, position),
        Instruction::JumpIfFalseKeep(target, ()) => Instruction::JumpIfFalseKeep(target, position),
        Instruction::JumpIfTrueKeep(target, ()) => Instruction::JumpIfTrueKeep(target, position),
        Instruction::Call(function, argc, ()) => Instruction::Call(function, argc, position),
        Instruction::ArrayNew(type_id, count, ()) => {
            Instruction::ArrayNew(type_id, count, position)
        }
        Instruction::RecordNew(record_id, count, ()) => {
            Instruction::RecordNew(record_id, count, position)
        }
        Instruction::ArrayLen(()) => Instruction::ArrayLen(position),
        Instruction::ArrayGet(()) => Instruction::ArrayGet(position),
        Instruction::RecordGet(record_id, field, ()) => {
            Instruction::RecordGet(record_id, field, position)
        }
        Instruction::DeepEq(()) => Instruction::DeepEq(position),
        Instruction::NativeLength(()) => Instruction::NativeLength(position),
        Instruction::NativeSlice(type_id, ()) => Instruction::NativeSlice(type_id, position),
        Instruction::NativeJoin(()) => Instruction::NativeJoin(position),
        Instruction::NativeSplit(type_id, ()) => Instruction::NativeSplit(type_id, position),
        Instruction::Mutate(slot, indices, path, path_len, ()) => {
            Instruction::Mutate(slot, indices, path, path_len, position)
        }
        Instruction::MutatePath(slot, indices, path_id, path_len, ()) => {
            Instruction::MutatePath(slot, indices, path_id, path_len, position)
        }
        Instruction::Dup => Instruction::Dup,
        Instruction::ResultNew(type_id, is_err, ()) => {
            Instruction::ResultNew(type_id, is_err, position)
        }
        Instruction::ResultIsOk(()) => Instruction::ResultIsOk(position),
        Instruction::ResultPayload(type_id, is_err, ()) => {
            Instruction::ResultPayload(type_id, is_err, position)
        }
        Instruction::RefNew(result_type, ()) => Instruction::RefNew(result_type, position),
        Instruction::RefGet(result_type, ()) => Instruction::RefGet(result_type, position),
        Instruction::RefSet(result_type, ()) => Instruction::RefSet(result_type, position),
        Instruction::WeakDowngrade(result_type, ()) => {
            Instruction::WeakDowngrade(result_type, position)
        }
        Instruction::WeakUpgrade(result_type, ()) => {
            Instruction::WeakUpgrade(result_type, position)
        }
        Instruction::OptionIsSome(()) => Instruction::OptionIsSome(position),
        Instruction::OptionPayload(option_type, ()) => {
            Instruction::OptionPayload(option_type, position)
        }
        Instruction::Pop(()) => Instruction::Pop(position),
        Instruction::DropSlot(slot, ()) => Instruction::DropSlot(slot, position),
        Instruction::OwnNew(type_id, ()) => Instruction::OwnNew(type_id, position),
        Instruction::OwnMove(slot, ()) => Instruction::OwnMove(slot, position),
        Instruction::OwnClone(slot, ()) => Instruction::OwnClone(slot, position),
        Instruction::OwnIndex(slot, ()) => Instruction::OwnIndex(slot, position),
        Instruction::OwnField(slot, field, ()) => Instruction::OwnField(slot, field, position),
        Instruction::FunctionRef(template, ()) => Instruction::FunctionRef(template, position),
        Instruction::MakeClosure(template, count, own, ()) => {
            Instruction::MakeClosure(template, count, own, position)
        }
        Instruction::CallIndirect(type_id, argc, ()) => {
            Instruction::CallIndirect(type_id, argc, position)
        }
        Instruction::EnterScope(scope_id, local_base, local_slots, ()) => {
            Instruction::EnterScope(scope_id, local_base, local_slots, position)
        }
        Instruction::ExitScope(scope_id, ()) => Instruction::ExitScope(scope_id, position),
        Instruction::UnwindScopes(target_depth, ()) => {
            Instruction::UnwindScopes(target_depth, position)
        }
        Instruction::Return => Instruction::Return,
        Instruction::Halt => Instruction::Halt,
    }
}
