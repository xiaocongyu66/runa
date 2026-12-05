use crate::arena::{Arena, ArenaError, Handle};
use crate::budget::MemoryAuthority;
use crate::scope::{EXTERNAL_OWNER, ScopeOwnership};
use crate::{Error, Position, Program};
use std::borrow::Cow;
use std::io::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Int(i64),
    Bool(bool),
    Str(usize),
    Obj {
        handle: Handle,
        type_id: crate::semantic::TypeId,
    },
    Ref(u64),
    WeakRef(u64),
    Own(u64),
    Func(u64),
}

const STRING_HEADER_BYTES: u64 = 16;
pub(super) const INLINE_STRING_TAG: usize = 1usize << (usize::BITS - 1);
const SCOPED_STRING_TAG: usize = 1usize << (usize::BITS - 2);
const SCOPED_STRING_SLOT_BITS: u32 = 24;
const SCOPED_STRING_SLOT_MASK: usize = (1usize << SCOPED_STRING_SLOT_BITS) - 1;
#[cfg(target_pointer_width = "64")]
const SCOPED_STRING_GEN_BITS: u32 = 30;
#[cfg(target_pointer_width = "32")]
const SCOPED_STRING_GEN_BITS: u32 = 6;
const SCOPED_STRING_GEN_MASK: u32 = (1u32 << SCOPED_STRING_GEN_BITS) - 1;
const INLINE_STRING_LEN_BITS: u32 = 3;
const INLINE_STRING_LEN_SHIFT: u32 = usize::BITS - 1 - INLINE_STRING_LEN_BITS;
pub(super) const INLINE_STRING_BYTES: usize = (INLINE_STRING_LEN_SHIFT / 8) as usize;
const INLINE_STRING_LEN_MASK: usize =
    ((1usize << INLINE_STRING_LEN_BITS) - 1) << INLINE_STRING_LEN_SHIFT;
const INLINE_STRING_BYTE_MASK: usize = (1usize << INLINE_STRING_LEN_SHIFT) - 1;

pub(super) fn inline_string(value: &str) -> Option<usize> {
    let bytes = value.as_bytes();
    if bytes.len() > INLINE_STRING_BYTES {
        return None;
    }
    let mut encoded = INLINE_STRING_TAG | (bytes.len() << INLINE_STRING_LEN_SHIFT);
    for (index, &byte) in bytes.iter().enumerate() {
        encoded |= (byte as usize) << (index * 8);
    }
    Some(encoded)
}

fn inline_string_bytes(index: usize) -> Option<([u8; INLINE_STRING_BYTES], usize)> {
    if index & INLINE_STRING_TAG == 0 {
        return None;
    }
    let len = (index & INLINE_STRING_LEN_MASK) >> INLINE_STRING_LEN_SHIFT;
    if len > INLINE_STRING_BYTES {
        return None;
    }
    let packed = (index & INLINE_STRING_BYTE_MASK).to_le_bytes();
    let mut bytes = [0u8; INLINE_STRING_BYTES];
    bytes.copy_from_slice(&packed[..INLINE_STRING_BYTES]);
    Some((bytes, len))
}

struct StringSlot {
    value: Option<String>,
    generation: u32,
    bytes: u64,
}

struct StringSlab {
    slots: Vec<StringSlot>,
    free_slots: Vec<u32>,
    live_strings: usize,
    used_bytes: u64,
    quota_bytes: u64,
    ownership: ScopeOwnership,
    memory: MemoryAuthority,
}

impl StringSlab {
    fn new(quota_bytes: u64, memory: MemoryAuthority) -> Self {
        Self {
            slots: Vec::new(),
            free_slots: Vec::new(),
            live_strings: 0,
            used_bytes: 0,
            quota_bytes,
            ownership: ScopeOwnership::new(),
            memory,
        }
    }

    fn encode(slot: u32, generation: u32) -> usize {
        SCOPED_STRING_TAG
            | ((generation & SCOPED_STRING_GEN_MASK) as usize) << SCOPED_STRING_SLOT_BITS
            | slot as usize
    }

    fn decode(index: usize) -> Option<(u32, u32)> {
        if index & INLINE_STRING_TAG != 0 || index & SCOPED_STRING_TAG == 0 {
            return None;
        }
        Some((
            (index & SCOPED_STRING_SLOT_MASK) as u32,
            ((index >> SCOPED_STRING_SLOT_BITS) as u32) & SCOPED_STRING_GEN_MASK,
        ))
    }

    fn get(&self, index: usize) -> Option<&String> {
        let (slot, generation) = Self::decode(index)?;
        let entry = self.slots.get(usize::try_from(slot).ok()?)?;
        if entry.generation != generation {
            return None;
        }
        entry.value.as_ref()
    }

    fn push(&mut self, value: String, position: Position) -> Result<usize, Error> {
        let bytes = u64::try_from(value.len())
            .ok()
            .and_then(|len| len.checked_add(STRING_HEADER_BYTES))
            .ok_or_else(|| resource_err(position, "runtime string size overflow"))?;
        let total = self
            .used_bytes
            .checked_add(bytes)
            .ok_or_else(|| resource_err(position, "runtime string quota overflow"))?;
        // One authority decides: the shared ledger across the run, or this pool's own
        // quota. Never both, never neither.
        if self.memory.is_pools() && total > self.quota_bytes {
            return Err(resource_err(position, "runtime string quota exceeded"));
        }
        let additional = usize::from(self.free_slots.is_empty());
        if self.slots.len().checked_add(additional).is_none() {
            return Err(resource_err(position, "runtime string index overflow"));
        }
        self.slots
            .try_reserve(additional)
            .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
        self.ownership
            .resize_slots(self.slots.len() + additional)
            .map_err(|_| resource_err(position, "runtime string scope allocation failed"))?;
        self.ownership
            .reserve_current(1)
            .map_err(|_| resource_err(position, "runtime string scope allocation failed"))?;
        let reused = self.free_slots.pop();
        let slot = if let Some(slot) = reused {
            slot
        } else {
            let slot = u32::try_from(self.slots.len())
                .map_err(|_| resource_err(position, "runtime string index overflow"))?;
            if slot as usize > SCOPED_STRING_SLOT_MASK {
                return Err(resource_err(
                    position,
                    "runtime string handle range exhausted",
                ));
            }
            self.slots.push(StringSlot {
                value: None,
                generation: 1,
                bytes: 0,
            });
            slot
        };
        let entry = &mut self.slots[slot as usize];
        let generation = if reused.is_some() {
            entry.generation
        } else {
            1
        };
        if generation == 0 {
            return Err(resource_err(
                position,
                "runtime string handle range exhausted",
            ));
        }
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Preflight so a rejection happens before the slot is touched.
            ledger
                .would_charge(bytes)
                .map_err(|error| ledger.exhausted(position, error))?;
        }
        self.ownership
            .record(slot)
            .map_err(|_| resource_err(position, "runtime string scope allocation failed"))?;
        entry.value = Some(value);
        entry.bytes = bytes;
        self.live_strings += 1;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Committed last, exactly where the pool's own byte count is, so a
            // failure anywhere above leaves both untouched.
            ledger
                .try_charge(bytes)
                .map_err(|error| ledger.exhausted(position, error))?;
        }
        self.used_bytes = total;
        Ok(Self::encode(slot, generation))
    }

    fn free_allocations(&mut self, allocations: Vec<u32>, position: Position) -> Result<(), Error> {
        for slot in allocations {
            let index = usize::try_from(slot)
                .map_err(|_| resource_err(position, "invalid runtime string handle"))?;
            let entry = self
                .slots
                .get_mut(index)
                .ok_or_else(|| resource_err(position, "invalid runtime string handle"))?;
            let value = entry
                .value
                .take()
                .ok_or_else(|| resource_err(position, "invalid runtime string handle"))?;
            let bytes = entry.bytes;
            self.used_bytes = self
                .used_bytes
                .checked_sub(bytes)
                .ok_or_else(|| resource_err(position, "runtime string quota underflow"))?;
            if let MemoryAuthority::Shared(ledger) = &self.memory {
                // Only the real release point refunds, exactly once per allocation.
                // Refunding an uncharged amount is reported, not panicked, and the
                // refund sits directly beside the pool decrement so no fallible
                // step can leave the two counters diverged.
                ledger
                    .refund(bytes)
                    .map_err(|_| resource_err(position, "runtime string quota underflow"))?;
            }
            entry.bytes = 0;
            entry.generation = entry.generation.wrapping_add(1) & SCOPED_STRING_GEN_MASK;
            self.live_strings = self
                .live_strings
                .checked_sub(1)
                .ok_or_else(|| resource_err(position, "runtime string quota underflow"))?;
            if entry.generation != 0 {
                self.free_slots.push(slot);
            }
            drop(value);
        }
        Ok(())
    }

    fn exit_scope(&mut self, position: Position) -> Result<(), Error> {
        let count = self.ownership.current_allocations().len();
        self.free_slots
            .try_reserve(count)
            .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
        let allocations = self
            .ownership
            .pop_scope()
            .map_err(|_| resource_err(position, "invalid runtime string scope"))?;
        self.free_allocations(allocations, position)
    }

    fn unwind_to(&mut self, depth: usize, position: Position) -> Result<(), Error> {
        let count = self.ownership.allocation_count_from(depth);
        self.free_slots
            .try_reserve(count)
            .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
        let batches = self
            .ownership
            .unwind_to(depth)
            .map_err(|_| resource_err(position, "invalid runtime string scope depth"))?;
        for allocations in batches {
            self.free_allocations(allocations, position)?;
        }
        Ok(())
    }

    fn transfer(&mut self, index: usize, target: u64, position: Position) -> Result<(), Error> {
        let Some((slot, generation)) = Self::decode(index) else {
            return Ok(());
        };
        let entry = self
            .slots
            .get(slot as usize)
            .ok_or_else(|| resource_err(position, "invalid runtime string handle"))?;
        if entry.generation != generation || entry.value.is_none() {
            return Err(resource_err(position, "invalid runtime string handle"));
        }
        self.ownership
            .transfer(slot, target)
            .map_err(|_| resource_err(position, "invalid runtime string scope transfer"))
    }

    fn take_external(&mut self, index: usize, position: Position) -> Result<(), Error> {
        let Some((slot, generation)) = Self::decode(index) else {
            return Ok(());
        };
        if self.ownership.owner(slot) != Some(EXTERNAL_OWNER) {
            return Err(resource_err(
                position,
                "runtime string is not externally owned",
            ));
        }
        self.free_slots
            .try_reserve(1)
            .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
        let entry = self
            .slots
            .get_mut(slot as usize)
            .ok_or_else(|| resource_err(position, "invalid runtime string handle"))?;
        if entry.generation != generation || entry.value.is_none() {
            return Err(resource_err(position, "invalid runtime string handle"));
        }
        self.ownership
            .clear_slot(slot)
            .map_err(|_| resource_err(position, "invalid runtime string owner"))?;
        let value = entry
            .value
            .take()
            .ok_or_else(|| resource_err(position, "invalid runtime string handle"))?;
        let bytes = entry.bytes;
        self.used_bytes = self
            .used_bytes
            .checked_sub(bytes)
            .ok_or_else(|| resource_err(position, "runtime string quota underflow"))?;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // A real release point, exactly like scope teardown: an externally
            // owned string leaving its owner must return its bytes. Missing it
            // here drained the shared total on every ref-held string release.
            // Refunding an uncharged amount is reported, not panicked, and the
            // refund sits directly beside the pool decrement so no fallible step
            // can leave the two counters diverged.
            ledger
                .refund(bytes)
                .map_err(|_| resource_err(position, "runtime string quota underflow"))?;
        }
        entry.bytes = 0;
        entry.generation = entry.generation.wrapping_add(1) & SCOPED_STRING_GEN_MASK;
        self.live_strings = self
            .live_strings
            .checked_sub(1)
            .ok_or_else(|| resource_err(position, "runtime string quota underflow"))?;
        if entry.generation != 0 {
            self.free_slots.push(slot);
        }
        drop(value);
        Ok(())
    }
}

pub(super) struct StringPool<'a> {
    constants: &'a [String],
    runtime: Vec<String>,
    pub(super) used_bytes: u64,
    quota_bytes: u64,
    slab: StringSlab,
    scoped: bool,
    memory: MemoryAuthority,
}

impl<'a> StringPool<'a> {
    #[cfg(test)]
    pub(super) fn new(constants: &'a [String], quota_bytes: u64) -> Self {
        Self::with_memory_ledger(constants, quota_bytes, false, MemoryAuthority::pools())
    }

    pub(super) fn with_memory_ledger(
        constants: &'a [String],
        quota_bytes: u64,
        scoped: bool,
        memory: MemoryAuthority,
    ) -> Self {
        Self {
            constants,
            runtime: Vec::new(),
            used_bytes: 0,
            quota_bytes,
            slab: StringSlab::new(quota_bytes, memory.clone()),
            scoped,
            memory,
        }
    }

    #[cfg(test)]
    pub(super) fn new_scoped(constants: &'a [String], quota_bytes: u64) -> Self {
        Self::with_memory_ledger(constants, quota_bytes, true, MemoryAuthority::pools())
    }

    pub(super) fn with_string<T>(&self, index: usize, f: impl FnOnce(&str) -> T) -> Option<T> {
        if let Some((bytes, len)) = inline_string_bytes(index) {
            return std::str::from_utf8(&bytes[..len]).ok().map(f);
        }
        if index < self.constants.len() {
            return self.constants.get(index).map(|value| f(value.as_str()));
        }
        if self.scoped {
            return self.slab.get(index).map(|value| f(value.as_str()));
        }
        self.runtime
            .get(index - self.constants.len())
            .map(|value| f(value.as_str()))
    }

    pub(super) fn get_cow(&self, index: usize) -> Option<Cow<'_, str>> {
        if let Some((bytes, len)) = inline_string_bytes(index) {
            return Some(Cow::Owned(String::from_utf8(bytes[..len].to_vec()).ok()?));
        }
        if index < self.constants.len() {
            return self
                .constants
                .get(index)
                .map(|value| Cow::Borrowed(value.as_str()));
        }
        if self.scoped {
            return self
                .slab
                .get(index)
                .map(|value| Cow::Borrowed(value.as_str()));
        }
        self.runtime
            .get(index - self.constants.len())
            .map(|value| Cow::Borrowed(value.as_str()))
    }

    pub(super) fn eq(&self, a: usize, b: usize) -> Option<bool> {
        self.with_string(a, |a| self.with_string(b, |b| a == b))
            .flatten()
    }

    pub(super) fn push(&mut self, value: String, position: Position) -> Result<usize, Error> {
        if let Some(index) = inline_string(&value) {
            return Ok(index);
        }
        if self.scoped {
            return self.slab.push(value, position);
        }
        let bytes = u64::try_from(value.len())
            .ok()
            .and_then(|len| len.checked_add(STRING_HEADER_BYTES))
            .ok_or_else(|| resource_err(position, "runtime string size overflow"))?;
        // Only runtime-allocated strings reach here: inline short strings return
        // early above, and `constants` is borrowed read-only from the Program.
        // One authority decides: the shared ledger across the run, or this
        // pool's own quota. Never both, never neither.
        let total = self
            .used_bytes
            .checked_add(bytes)
            .ok_or_else(|| resource_err(position, "runtime string quota overflow"))?;
        if self.memory.is_pools() && total > self.quota_bytes {
            return Err(resource_err(position, "runtime string quota exceeded"));
        }
        let index = self
            .constants
            .len()
            .checked_add(self.runtime.len())
            .ok_or_else(|| resource_err(position, "runtime string index overflow"))?;
        self.runtime
            .try_reserve(1)
            .map_err(|e| resource_err(position, &format!("allocation failed: {e}")))?;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Charge only after the fallible reserves so a failure cannot leave
            // a charge committed without the string it belongs to.
            ledger
                .try_charge(bytes)
                .map_err(|error| ledger.exhausted(position, error))?;
        }
        self.runtime.push(value);
        self.used_bytes = total;
        Ok(index)
    }

    pub(super) fn clone_string(
        &mut self,
        index: usize,
        position: Position,
    ) -> Result<usize, Error> {
        if !self.scoped || StringSlab::decode(index).is_none() {
            return Ok(index);
        }
        let value = self
            .slab
            .get(index)
            .ok_or_else(|| err(position, "string index out of bounds"))?
            .clone();
        self.slab.push(value, position)
    }

    pub(super) fn push_scope(&mut self) -> Result<u64, Error> {
        if self.scoped {
            self.slab
                .ownership
                .push_scope()
                .map_err(|_| resource_err(Position { line: 1, column: 1 }, "string scope overflow"))
        } else {
            Ok(0)
        }
    }

    #[cfg(test)]
    pub(super) fn current_owner(&self) -> u64 {
        if self.scoped {
            self.slab.ownership.current_owner()
        } else {
            0
        }
    }

    #[cfg(test)]
    pub(super) fn used_bytes(&self) -> u64 {
        if self.scoped {
            self.slab.used_bytes
        } else {
            self.used_bytes
        }
    }

    pub(super) fn exit_scope(&mut self, position: Position) -> Result<(), Error> {
        if self.scoped {
            self.slab.exit_scope(position)
        } else {
            Ok(())
        }
    }

    pub(super) fn unwind_to(&mut self, depth: usize, position: Position) -> Result<(), Error> {
        if self.scoped {
            self.slab.unwind_to(depth, position)
        } else {
            Ok(())
        }
    }

    pub(super) fn transfer_string(
        &mut self,
        index: usize,
        target: u64,
        position: Position,
    ) -> Result<(), Error> {
        if self.scoped {
            self.slab.transfer(index, target, position)
        } else {
            Ok(())
        }
    }

    pub(super) fn take_external_string(
        &mut self,
        index: usize,
        position: Position,
    ) -> Result<(), Error> {
        if self.scoped {
            self.slab.take_external(index, position)
        } else {
            Ok(())
        }
    }
}

pub(super) fn err(p: Position, m: &str) -> Error {
    Error::at(crate::ErrorKind::Runtime, p, m)
}

pub(super) fn resource_err(p: Position, m: &str) -> Error {
    Error::at(crate::ErrorKind::Resource, p, m)
}

pub(super) fn arena_err(position: Position, error: ArenaError) -> Error {
    let kind = match error {
        ArenaError::QuotaExceeded
        | ArenaError::SharedQuotaExceeded(_)
        | ArenaError::HandleOverflow
        | ArenaError::SizeOverflow
        | ArenaError::Allocation(_) => crate::ErrorKind::Resource,
        ArenaError::StageMismatch | ArenaError::StaleReservation => crate::ErrorKind::Runtime,
    };
    let error = match error {
        ArenaError::SharedQuotaExceeded(detail) => {
            return Error::at(kind, position, "shared memory budget exhausted")
                .with_resource_detail(*detail);
        }
        error => error,
    };
    Error::at(kind, position, error.to_string())
}

pub(super) fn host_io_err(p: Position, m: &str) -> Error {
    Error::at(crate::ErrorKind::HostIo, p, m)
}

pub(super) const MAX_AGGREGATE_DEPTH: usize = 256;

pub(super) fn write_object<W: Write>(
    output: &mut W,
    handle: Handle,
    type_id: crate::semantic::TypeId,
    arena: &Arena<Value>,
    program: &Program,
    strings: &StringPool<'_>,
    position: Position,
) -> Result<(), Error> {
    fn write_value(
        output: &mut String,
        value: Value,
        arena: &Arena<Value>,
        program: &Program,
        strings: &StringPool<'_>,
        position: Position,
        depth: usize,
    ) -> Result<(), Error> {
        if depth > MAX_AGGREGATE_DEPTH {
            return Err(resource_err(position, "aggregate nesting limit exceeded"));
        }
        use std::fmt::Write as FmtWrite;
        match value {
            Value::Int(n) => {
                write!(output, "{n}").unwrap();
                Ok(())
            }
            Value::Bool(b) => {
                write!(output, "{b}").unwrap();
                Ok(())
            }
            Value::Str(index) => {
                strings
                    .with_string(index, |text| output.push_str(text))
                    .ok_or_else(|| err(position, "string index out of bounds"))?;
                Ok(())
            }
            Value::Ref(bits) => {
                let id = super::rc::RcId::from_bits(bits);
                write!(output, "Ref#{}:{}", id.slot(), id.generation()).unwrap();
                Ok(())
            }
            Value::WeakRef(bits) => {
                let id = super::rc::RcId::from_bits(bits);
                write!(output, "WeakRef#{}:{}", id.slot(), id.generation()).unwrap();
                Ok(())
            }
            Value::Func(template) => {
                write!(output, "Fn#{template}").unwrap();
                Ok(())
            }
            Value::Own(_) => Err(err(
                position,
                "own value cannot be embedded in an aggregate",
            )),
            Value::Obj { handle, type_id } => {
                let fields = arena
                    .get(handle)
                    .ok_or_else(|| err(position, "invalid object handle"))?;
                match program.types.get(type_id.0 as usize) {
                    Some(crate::semantic::TypeDesc::Fn { .. }) => {
                        write!(output, "Closure#{}:{}", handle.index(), type_id.0).unwrap();
                        Ok(())
                    }
                    Some(crate::semantic::TypeDesc::Array(_)) => {
                        output.push('[');
                        for (index, child) in fields.iter().enumerate() {
                            if index > 0 {
                                output.push_str(", ");
                            }
                            write_value(
                                output,
                                *child,
                                arena,
                                program,
                                strings,
                                position,
                                depth + 1,
                            )?;
                        }
                        output.push(']');
                        Ok(())
                    }
                    Some(crate::semantic::TypeDesc::Result { .. }) => {
                        if fields.len() != 2 {
                            return Err(err(position, "invalid Result object layout"));
                        }
                        let (variant, payload) = match fields[0] {
                            Value::Int(0) => ("Ok", fields[1]),
                            Value::Int(1) => ("Err", fields[1]),
                            _ => return Err(err(position, "invalid Result object tag")),
                        };
                        output.push_str(variant);
                        output.push('(');
                        write_value(
                            output,
                            payload,
                            arena,
                            program,
                            strings,
                            position,
                            depth + 1,
                        )?;
                        output.push(')');
                        Ok(())
                    }
                    Some(crate::semantic::TypeDesc::Option(_)) => {
                        if fields.len() != 2 {
                            return Err(err(position, "invalid Option object layout"));
                        }
                        match fields[0] {
                            Value::Int(0) => {
                                output.push_str("None");
                                Ok(())
                            }
                            Value::Int(1) => {
                                output.push_str("Some(");
                                write_value(
                                    output,
                                    fields[1],
                                    arena,
                                    program,
                                    strings,
                                    position,
                                    depth + 1,
                                )?;
                                output.push(')');
                                Ok(())
                            }
                            _ => Err(err(position, "invalid Option object tag")),
                        }
                    }
                    Some(crate::semantic::TypeDesc::Record(record_id)) => {
                        let layout = program
                            .records
                            .get(record_id.0 as usize)
                            .ok_or_else(|| err(position, "record layout out of bounds"))?;
                        if fields.len() != layout.fields.len() {
                            return Err(err(position, "record object/layout mismatch"));
                        }
                        output.push_str(&format!("{} {{ ", layout.name));
                        for (index, (field, child)) in layout.fields.iter().zip(fields).enumerate()
                        {
                            if index > 0 {
                                output.push_str(", ");
                            }
                            output.push_str(&format!("{}: ", field.name));
                            write_value(
                                output,
                                *child,
                                arena,
                                program,
                                strings,
                                position,
                                depth + 1,
                            )?;
                        }
                        output.push_str(" }");
                        Ok(())
                    }
                    _ => Err(err(position, "object has non-aggregate type")),
                }
            }
        }
        .map_err(|e| host_io_err(position, &format!("output error: {e}")))
    }
    let mut buffer = String::new();
    write_value(
        &mut buffer,
        Value::Obj { handle, type_id },
        arena,
        program,
        strings,
        position,
        0,
    )?;
    output
        .write_all(buffer.as_bytes())
        .map_err(|e| host_io_err(position, &format!("output error: {e}")))
}

pub(super) fn format_value(
    value: Value,
    arena: &Arena<Value>,
    program: &Program,
    strings: &StringPool<'_>,
    position: Position,
) -> Result<String, Error> {
    match value {
        Value::Int(value) => Ok(value.to_string()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Str(index) => strings
            .get_cow(index)
            .map(|value| value.into_owned())
            .ok_or_else(|| err(position, "string index out of bounds")),
        Value::Ref(bits) => {
            let id = super::rc::RcId::from_bits(bits);
            Ok(format!("Ref#{}:{}", id.slot(), id.generation()))
        }
        Value::WeakRef(bits) => {
            let id = super::rc::RcId::from_bits(bits);
            Ok(format!("WeakRef#{}:{}", id.slot(), id.generation()))
        }
        Value::Func(template) => Ok(format!("Fn#{template}")),
        Value::Own(_) => Err(err(position, "own value cannot be formatted implicitly")),
        Value::Obj { handle, type_id } => {
            let mut output = Vec::new();
            write_object(
                &mut output,
                handle,
                type_id,
                arena,
                program,
                strings,
                position,
            )?;
            String::from_utf8(output).map_err(|_| err(position, "invalid runtime value encoding"))
        }
    }
}

pub(super) fn finish_entry(
    value: Value,
    program: &Program,
    arena: &Arena<Value>,
    strings: &StringPool<'_>,
    position: Position,
) -> Result<(), Error> {
    let entry = program
        .entry_function
        .ok_or_else(|| err(position, "return outside a function"))?;
    let Value::Obj { handle, type_id } = value else {
        return Err(err(position, "entry function must return Result"));
    };
    if Some(type_id)
        != program
            .function_types
            .get(entry)
            .map(|signature| signature.result)
    {
        return Err(err(position, "entry function return type mismatch"));
    }
    let fields = arena
        .get(handle)
        .ok_or_else(|| err(position, "invalid entry Result handle"))?;
    if fields.len() != 2 {
        return Err(err(position, "invalid entry Result layout"));
    }
    match fields[0] {
        Value::Int(0) => Ok(()),
        Value::Int(1) => {
            let payload = format_value(fields[1], arena, program, strings, position)?;
            Err(err(position, &format!("Err({payload})")))
        }
        _ => Err(err(position, "invalid entry Result tag")),
    }
}

pub(super) fn string_text<'a>(
    value: Value,
    strings: &'a StringPool<'_>,
    position: Position,
) -> Result<Cow<'a, str>, Error> {
    match value {
        Value::Str(index) => strings
            .get_cow(index)
            .ok_or_else(|| err(position, "string index out of bounds")),
        _ => Err(err(position, "expected string")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSITION: Position = Position { line: 1, column: 1 };

    #[test]
    fn scoped_strings_refund_and_reuse_slots_with_new_generations() {
        let mut strings = StringPool::new_scoped(&[], 128);
        strings.push_scope().unwrap();
        let old = strings
            .push("runtime string".to_string(), POSITION)
            .unwrap();
        assert_eq!(strings.used_bytes(), 30);
        strings.exit_scope(POSITION).unwrap();
        assert_eq!(strings.used_bytes(), 0);
        assert!(
            strings
                .with_string(old, |value| value.to_string())
                .is_none()
        );

        strings.push_scope().unwrap();
        let new = strings
            .push("runtime string".to_string(), POSITION)
            .unwrap();
        assert_ne!(new, old);
        assert!(
            strings
                .with_string(old, |value| value.to_string())
                .is_none()
        );
        assert_eq!(
            strings.with_string(new, |value| value.to_string()),
            Some("runtime string".to_string())
        );
    }

    #[test]
    fn scoped_string_transfer_preserves_only_the_target_owner() {
        let mut strings = StringPool::new_scoped(&[], 128);
        let root = strings.current_owner();
        strings.push_scope().unwrap();
        let index = strings
            .push("escaped runtime string".to_string(), POSITION)
            .unwrap();
        strings.transfer_string(index, root, POSITION).unwrap();
        strings.exit_scope(POSITION).unwrap();
        assert_eq!(
            strings.with_string(index, |value| value.to_string()),
            Some("escaped runtime string".to_string())
        );

        strings.push_scope().unwrap();
        let child = strings.current_owner();
        strings.transfer_string(index, child, POSITION).unwrap();
        strings.exit_scope(POSITION).unwrap();
        assert!(
            strings
                .with_string(index, |value| value.to_string())
                .is_none()
        );
        assert_eq!(strings.used_bytes(), 0);
    }

    #[test]
    fn scoped_string_copies_are_independent_but_constants_are_shared() {
        let constants = vec!["constant".to_string()];
        let mut strings = StringPool::new_scoped(&constants, 128);
        strings.push_scope().unwrap();
        let original = strings
            .push("runtime string".to_string(), POSITION)
            .unwrap();
        let copied = strings.clone_string(original, POSITION).unwrap();
        assert_ne!(original, copied);
        assert_eq!(strings.clone_string(0, POSITION).unwrap(), 0);
        assert_eq!(strings.used_bytes(), 60);
        strings.exit_scope(POSITION).unwrap();
        assert_eq!(strings.used_bytes(), 0);
    }

    #[test]
    fn scoped_inline_strings_do_not_consume_quota() {
        let mut strings = StringPool::new_scoped(&[], 0);
        strings.push_scope().unwrap();
        let index = strings.push("abc".to_string(), POSITION).unwrap();
        assert_eq!(index, inline_string("abc").unwrap());
        assert_eq!(strings.used_bytes(), 0);
        assert_eq!(
            strings.with_string(index, |value| value.to_string()),
            Some("abc".to_string())
        );
    }
}
