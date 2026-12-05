use std::collections::TryReserveError;

use crate::arena::Arena;
use crate::budget::{
    BudgetDimension, BudgetExhausted, BudgetScope, BudgetScopeKind, MemoryAuthority,
    MemoryChargeError, MemoryLedger,
};
use crate::semantic::TypeId;
use crate::{Error, ErrorKind, Position, Program};

use super::rc::RcHeap;
use super::value::{StringPool, Value, err};

pub(crate) const DEFAULT_OWN_BYTE_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_OWN_SLOTS: usize = 1_000_000;
const OWN_SLOT_HEADER_BYTES: u64 = 32;
const OWN_VALUE_HEADER_BYTES: u64 = 16;

mod value;
pub(crate) use value::OwnValue;

pub(super) struct ProjectionContext<'a, 's> {
    pub arena: &'a mut Arena<Value>,
    pub strings: &'a mut StringPool<'s>,
    pub rc: &'a mut RcHeap,
    pub program: &'a Program,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct OwnId(u64);

impl OwnId {
    pub(super) fn new(slot: u32, generation: u32) -> Self {
        Self((u64::from(generation) << 32) | u64::from(slot))
    }

    pub(super) fn bits(self) -> u64 {
        self.0
    }

    pub(super) fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    pub(super) fn slot(self) -> usize {
        self.0 as u32 as usize
    }

    pub(super) fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }
}

#[derive(Debug)]
pub(crate) struct OwnAllocError {
    pub error: OwnError,
    pub value: OwnValue,
}

#[derive(Debug)]
pub(crate) enum OwnError {
    InvalidHandle,
    Quota,
    SharedQuotaExceeded(Box<crate::BudgetExhausted>),
    SizeOverflow,
    HandleOverflow,
    Allocation(TryReserveError),
}

impl OwnError {
    pub(super) fn into_error(self, position: Position) -> Error {
        let error = match self {
            Self::SharedQuotaExceeded(detail) => {
                return Error::at(
                    ErrorKind::Resource,
                    position,
                    "shared memory budget exhausted",
                )
                .with_resource_detail(*detail);
            }
            error => error,
        };
        match error {
            Self::InvalidHandle => Error::at(ErrorKind::Runtime, position, "invalid own handle"),
            Self::Quota => Error::at(ErrorKind::Resource, position, "own heap quota exceeded"),
            Self::SharedQuotaExceeded(_) => unreachable!("shared budget detail is returned above"),
            Self::SizeOverflow => {
                Error::at(ErrorKind::Resource, position, "own value size overflow")
            }
            Self::HandleOverflow => Error::at(
                ErrorKind::Resource,
                position,
                "own heap handle range exhausted",
            ),
            Self::Allocation(error) => Error::at(
                ErrorKind::Resource,
                position,
                format!("own heap allocation failed: {error}"),
            ),
        }
    }
}

enum OwnState {
    Free { next_free: Option<u32> },
    Retired,
    Live { value: OwnValue },
}

struct OwnSlot {
    generation: u32,
    type_id: TypeId,
    state: OwnState,
}

pub(crate) struct OwnHeap {
    slots: Vec<OwnSlot>,
    free_head: Option<u32>,
    used_bytes: u64,
    quota_bytes: u64,
    memory: MemoryAuthority,
}

impl OwnHeap {
    #[cfg(test)]
    pub(super) fn new(quota_bytes: u64) -> Self {
        Self::with_memory_ledger(quota_bytes, MemoryAuthority::pools())
    }

    pub(super) fn with_memory_ledger(quota_bytes: u64, memory: MemoryAuthority) -> Self {
        Self {
            slots: Vec::new(),
            free_head: None,
            used_bytes: 0,
            quota_bytes,
            memory,
        }
    }

    #[cfg(test)]
    pub(super) fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub(super) fn alloc(&mut self, value: OwnValue, type_id: TypeId) -> Result<OwnId, OwnError> {
        self.try_alloc(value, type_id).map_err(|error| error.error)
    }

    pub(super) fn try_alloc(
        &mut self,
        value: OwnValue,
        type_id: TypeId,
    ) -> Result<OwnId, OwnAllocError> {
        let mut value = Some(value);
        self.alloc_inner(&mut value, type_id)
            .map_err(|error| OwnAllocError {
                error,
                value: value.expect("failed own allocation must return its payload"),
            })
    }

    fn alloc_inner(
        &mut self,
        value: &mut Option<OwnValue>,
        type_id: TypeId,
    ) -> Result<OwnId, OwnError> {
        let charge = value
            .as_ref()
            .expect("own payload is present")
            .logical_size()?
            .checked_add(OWN_SLOT_HEADER_BYTES)
            .ok_or(OwnError::SizeOverflow)?;
        loop {
            if let Some(index) = self.free_head {
                let index = usize::try_from(index).map_err(|_| OwnError::InvalidHandle)?;
                let handle = u32::try_from(index).map_err(|_| OwnError::HandleOverflow)?;
                let (next_free, generation) = {
                    let slot = self.slots.get(index).ok_or(OwnError::InvalidHandle)?;
                    let OwnState::Free { next_free } = slot.state else {
                        return Err(OwnError::InvalidHandle);
                    };
                    (next_free, slot.generation)
                };
                let Some(generation) = generation.checked_add(1) else {
                    self.slots[index].state = OwnState::Retired;
                    self.free_head = next_free;
                    continue;
                };
                self.charge(charge)?;
                let slot = &mut self.slots[index];
                slot.generation = generation;
                slot.type_id = type_id;
                slot.state = OwnState::Live {
                    value: value.take().expect("own payload is present"),
                };
                self.free_head = next_free;
                return Ok(OwnId::new(handle, generation));
            }
            if self.slots.len() >= MAX_OWN_SLOTS {
                return Err(OwnError::Quota);
            }
            let index = self.slots.len();
            let handle = u32::try_from(index).map_err(|_| OwnError::HandleOverflow)?;
            self.slots.try_reserve(1).map_err(OwnError::Allocation)?;
            self.charge(charge)?;
            self.slots.push(OwnSlot {
                generation: 1,
                type_id,
                state: OwnState::Live {
                    value: value.take().expect("own payload is present"),
                },
            });
            return Ok(OwnId::new(handle, 1));
        }
    }

    pub(super) fn take(&mut self, id: OwnId) -> Result<OwnValue, OwnError> {
        let charge = OWN_SLOT_HEADER_BYTES
            .checked_add(self.live_value(id)?.logical_size()?)
            .ok_or(OwnError::SizeOverflow)?;
        let index = id.slot();
        let slot = &mut self.slots[index];
        let OwnState::Live { .. } = slot.state else {
            return Err(OwnError::InvalidHandle);
        };
        let value = match std::mem::replace(&mut slot.state, OwnState::Retired) {
            OwnState::Live { value } => value,
            _ => unreachable!(),
        };
        self.refund(charge)?;
        self.slots[index].state = OwnState::Free {
            next_free: self.free_head,
        };
        self.free_head = Some(index as u32);
        Ok(value)
    }

    pub(super) fn type_id(&self, id: OwnId) -> Result<TypeId, OwnError> {
        Ok(self.live_slot(id)?.type_id)
    }

    pub(super) fn clone_owned_value(&self, id: OwnId) -> Result<OwnValue, OwnError> {
        Ok(self.live_value(id)?.clone())
    }

    pub(super) fn retain_refs(
        &self,
        id: OwnId,
        rc: &mut RcHeap,
        position: Position,
    ) -> Result<(), Error> {
        self.live_value(id)
            .map_err(|error| error.into_error(position))?
            .retain_refs(rc, position)
    }

    pub(super) fn project_index(
        &self,
        id: OwnId,
        index: usize,
        context: &mut ProjectionContext<'_, '_>,
        position: Position,
    ) -> Result<Value, Error> {
        let ProjectionContext {
            arena,
            strings,
            rc,
            program,
        } = context;
        let OwnValue::Array { items, .. } = self
            .live_value(id)
            .map_err(|error| error.into_error(position))?
        else {
            return Err(err(position, "own index projection requires an array"));
        };
        let item = items
            .get(index)
            .ok_or_else(|| err(position, "array index out of bounds"))?;
        item.to_value(arena, strings, rc, program, position)
    }

    pub(super) fn project_field(
        &self,
        id: OwnId,
        field: usize,
        context: &mut ProjectionContext<'_, '_>,
        position: Position,
    ) -> Result<Value, Error> {
        let ProjectionContext {
            arena,
            strings,
            rc,
            program,
        } = context;
        let OwnValue::Record { fields, .. } = self
            .live_value(id)
            .map_err(|error| error.into_error(position))?
        else {
            return Err(err(position, "own field projection requires a record"));
        };
        let field = fields
            .get(field)
            .ok_or_else(|| err(position, "record field out of bounds"))?;
        field.to_value(arena, strings, rc, program, position)
    }

    fn live_value(&self, id: OwnId) -> Result<&OwnValue, OwnError> {
        match &self.live_slot(id)?.state {
            OwnState::Live { value } => Ok(value),
            OwnState::Free { .. } | OwnState::Retired => Err(OwnError::InvalidHandle),
        }
    }

    fn live_slot(&self, id: OwnId) -> Result<&OwnSlot, OwnError> {
        let slot = self.slots.get(id.slot()).ok_or(OwnError::InvalidHandle)?;
        if slot.generation != id.generation() {
            return Err(OwnError::InvalidHandle);
        }
        if !matches!(slot.state, OwnState::Live { .. }) {
            return Err(OwnError::InvalidHandle);
        }
        Ok(slot)
    }

    fn charge(&mut self, bytes: u64) -> Result<(), OwnError> {
        // One authority decides: the shared ledger across the run, or this pool's
        // own quota. Never both, never neither.
        let next = self.used_bytes.checked_add(bytes).ok_or(OwnError::Quota)?;
        match &self.memory {
            MemoryAuthority::Shared(ledger) => {
                ledger.try_charge(bytes).map_err(|error| {
                    OwnError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
                })?;
            }
            MemoryAuthority::Pools if next > self.quota_bytes => {
                return Err(OwnError::Quota);
            }
            MemoryAuthority::Pools => {}
        }
        self.used_bytes = next;
        Ok(())
    }

    fn refund(&mut self, bytes: u64) -> Result<(), OwnError> {
        self.used_bytes = self
            .used_bytes
            .checked_sub(bytes)
            .ok_or(OwnError::InvalidHandle)?;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Only the real release point refunds, exactly once per allocation.
            // Refunding an uncharged amount is reported, not panicked, mirroring
            // the pool's own underflow handling above.
            ledger.refund(bytes).map_err(|_| OwnError::InvalidHandle)?;
        }
        Ok(())
    }
}

fn memory_detail(ledger: &MemoryLedger, error: &MemoryChargeError) -> BudgetExhausted {
    let (remaining, requested) = match *error {
        MemoryChargeError::Hard {
            remaining,
            requested,
            ..
        }
        | MemoryChargeError::Aborted {
            remaining,
            requested,
            ..
        } => (remaining, requested),
    };
    BudgetExhausted {
        scope: BudgetScope {
            id: 0,
            kind: BudgetScopeKind::Run,
        },
        dimension: BudgetDimension::Memory,
        requested,
        remaining,
        limit: ledger.hard(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::cleanup::release_owned;
    use super::super::value::inline_string;
    use super::*;
    use crate::semantic::TypeDesc;

    const POSITION: Position = Position { line: 1, column: 1 };

    #[test]
    fn quota_failure_preserves_live_value_and_stale_handles_fail() {
        let mut heap = OwnHeap::new(OWN_SLOT_HEADER_BYTES + 8);
        let first = heap.alloc(OwnValue::Int(7), TypeId(0)).unwrap();
        assert_eq!(heap.used_bytes(), OWN_SLOT_HEADER_BYTES + 8);
        assert!(matches!(
            heap.alloc(OwnValue::Int(8), TypeId(0)),
            Err(OwnError::Quota)
        ));
        assert_eq!(heap.clone_owned_value(first).unwrap(), OwnValue::Int(7));
        assert_eq!(heap.take(first).unwrap(), OwnValue::Int(7));
        assert_eq!(heap.used_bytes(), 0);

        let second = heap.alloc(OwnValue::Int(9), TypeId(0)).unwrap();
        assert_eq!(first.slot(), second.slot());
        assert_ne!(first.generation(), second.generation());
        assert!(matches!(heap.take(first), Err(OwnError::InvalidHandle)));
        assert_eq!(heap.take(second).unwrap(), OwnValue::Int(9));
    }

    #[test]
    fn generation_exhaustion_retires_the_slot() {
        let mut heap = OwnHeap::new((OWN_SLOT_HEADER_BYTES + 8) * 2);
        let first = heap.alloc(OwnValue::Int(1), TypeId(0)).unwrap();
        let max = OwnId::new(first.slot() as u32, u32::MAX);
        heap.slots[first.slot()].generation = u32::MAX;
        assert_eq!(heap.take(max).unwrap(), OwnValue::Int(1));

        let second = heap.alloc(OwnValue::Int(2), TypeId(0)).unwrap();
        assert_ne!(first.slot(), second.slot());
        assert!(matches!(heap.take(first), Err(OwnError::InvalidHandle)));
        assert_eq!(heap.take(second).unwrap(), OwnValue::Int(2));
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn array_and_record_projection_do_not_move_the_source() {
        let mut heap = OwnHeap::new(1024);
        let array = heap
            .alloc(
                OwnValue::Array {
                    type_id: TypeId(1),
                    items: vec![OwnValue::Int(3), OwnValue::Int(4)],
                },
                TypeId(1),
            )
            .unwrap();
        let record = heap
            .alloc(
                OwnValue::Record {
                    type_id: TypeId(2),
                    fields: vec![OwnValue::Bool(true), OwnValue::Str("ok".into())],
                },
                TypeId(2),
            )
            .unwrap();
        let program = Program {
            features: crate::bytecode::features::SUPPORTED,
            code: Vec::new(),
            positions: Vec::new(),
            constants: Vec::new(),
            locals: 0,
            functions: Vec::new(),
            types: Vec::new(),
            records: Vec::new(),
            function_types: Vec::new(),
            local_types: Vec::new(),
            local_owns: Vec::new(),
            entry_function: None,
            mutation_paths: Vec::new(),
            region_budgets: Vec::new(),
        };
        let mut arena = Arena::new(1024);
        let mut strings = StringPool::new(&[], 1024);
        let mut rc = RcHeap::new(1024);

        assert_eq!(
            heap.project_index(
                array,
                1,
                &mut ProjectionContext {
                    arena: &mut arena,
                    strings: &mut strings,
                    rc: &mut rc,
                    program: &program,
                },
                POSITION
            )
            .unwrap(),
            Value::Int(4)
        );
        assert_eq!(
            heap.project_field(
                record,
                1,
                &mut ProjectionContext {
                    arena: &mut arena,
                    strings: &mut strings,
                    rc: &mut rc,
                    program: &program,
                },
                POSITION
            )
            .unwrap(),
            Value::Str(inline_string("ok").unwrap())
        );
        assert!(matches!(
            heap.clone_owned_value(array).unwrap(),
            OwnValue::Array { items, .. } if items.len() == 2
        ));
        assert!(matches!(
            heap.clone_owned_value(record).unwrap(),
            OwnValue::Record { fields, .. } if fields.len() == 2
        ));
    }

    #[test]
    fn own_reference_leaves_are_retained_and_released_once() {
        let mut rc = RcHeap::new(1024);
        let reference = rc.alloc(Value::Int(11), TypeId(0)).unwrap();
        let mut own = OwnHeap::new(1024);
        let id = own
            .alloc(OwnValue::Ref(reference.bits()), TypeId(0))
            .unwrap();
        own.retain_refs(id, &mut rc, POSITION).unwrap();

        assert_eq!(rc.release_ref(reference).unwrap(), None);
        let value = own.take(id).unwrap();
        let mut arena = Arena::new(1024);
        let mut strings = StringPool::new(&[], 1024);
        release_owned(value, &mut arena, &mut strings, &mut rc, &mut own, POSITION).unwrap();
        assert!(!rc.is_live(reference));
        assert_eq!(rc.used_bytes(), 0);
        assert_eq!(own.used_bytes(), 0);
    }

    #[test]
    fn tagged_own_values_round_trip_without_aliasing_arena_objects() {
        let types = vec![
            TypeDesc::Int,
            TypeDesc::Bool,
            TypeDesc::String,
            TypeDesc::Result {
                ok: TypeId(0),
                err: TypeId(2),
            },
            TypeDesc::Option(TypeId(0)),
        ];
        let program = Program {
            features: crate::bytecode::features::SUPPORTED,
            code: Vec::new(),
            positions: Vec::new(),
            constants: Vec::new(),
            locals: 0,
            functions: Vec::new(),
            types,
            records: Vec::new(),
            function_types: Vec::new(),
            local_types: Vec::new(),
            local_owns: Vec::new(),
            entry_function: None,
            mutation_paths: Vec::new(),
            region_budgets: Vec::new(),
        };
        let mut arena = Arena::new(1024);
        let mut stage = arena.preflight(&[2, 2]).unwrap();
        Arena::stage_object(&mut stage, vec![Value::Int(0), Value::Int(5)]).unwrap();
        Arena::stage_object(&mut stage, vec![Value::Int(1), Value::Int(6)]).unwrap();
        let handles = arena.commit(stage).unwrap();
        let mut strings = StringPool::new(&[], 1024);
        let mut rc = RcHeap::new(1024);
        let mut own = OwnHeap::new(1024);

        for (handle, type_id, expected_tag, expected_payload) in
            [(handles[0], TypeId(3), 0, 5), (handles[1], TypeId(4), 1, 6)]
        {
            let source = Value::Obj { handle, type_id };
            let value = OwnValue::from_value(source, &arena, &strings, &program, POSITION).unwrap();
            let id = own.alloc(value, type_id).unwrap();
            let copied = own
                .clone_owned_value(id)
                .unwrap()
                .to_value(&mut arena, &mut strings, &mut rc, &program, POSITION)
                .unwrap();
            let Value::Obj {
                handle: copied,
                type_id: copied_type,
            } = copied
            else {
                panic!("expected tagged object");
            };
            assert_eq!(copied_type, type_id);
            assert_eq!(
                arena.get(copied).unwrap(),
                &[Value::Int(expected_tag), Value::Int(expected_payload)]
            );
            assert_ne!(copied, handle);
        }
    }

    #[test]
    fn aggregate_own_values_convert_without_aliasing_arena_objects() {
        let types = vec![TypeDesc::Int, TypeDesc::Array(TypeId(0))];
        let mut arena = Arena::new(1024);
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![Value::Int(1), Value::Int(2)]).unwrap();
        let handle = arena.commit(stage).unwrap()[0];
        let source = Value::Obj {
            handle,
            type_id: TypeId(1),
        };
        let mut strings = StringPool::new(&[], 1024);
        let mut rc = RcHeap::new(1024);
        let mut own = OwnHeap::new(1024);
        let program = Program {
            features: crate::bytecode::features::SUPPORTED,
            code: Vec::new(),
            positions: Vec::new(),
            constants: Vec::new(),
            locals: 0,
            functions: Vec::new(),
            types,
            records: Vec::new(),
            function_types: Vec::new(),
            local_types: Vec::new(),
            local_owns: Vec::new(),
            entry_function: None,
            mutation_paths: Vec::new(),
            region_budgets: Vec::new(),
        };
        let value = OwnValue::from_value(source, &arena, &strings, &program, POSITION).unwrap();
        let id = own.alloc(value, TypeId(1)).unwrap();
        let copied = own
            .clone_owned_value(id)
            .unwrap()
            .to_value(&mut arena, &mut strings, &mut rc, &program, POSITION)
            .unwrap();
        let Value::Obj { handle: copied, .. } = copied else {
            panic!("expected array object");
        };
        assert_ne!(copied, handle);
        assert_eq!(arena.get(copied).unwrap(), &[Value::Int(1), Value::Int(2)]);
        assert_eq!(arena.get(handle).unwrap(), &[Value::Int(1), Value::Int(2)]);
        assert_eq!(arena.len(), 2);
    }
}
