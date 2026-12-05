use std::cell::{Cell, Ref, RefCell};
use std::collections::TryReserveError;

use crate::budget::{
    BudgetDimension, BudgetExhausted, BudgetScope, BudgetScopeKind, MemoryAuthority,
    MemoryChargeError, MemoryLedger,
};
use crate::{Error, ErrorKind, Position, semantic::TypeId};

use super::own::OwnValue;
use super::value::Value;

pub(crate) const DEFAULT_RC_BYTE_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_RC_SLOTS: usize = 1_000_000;
const LIVE_SLOT_BYTES: u64 = 80;
const DEAD_SLOT_BYTES: u64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RcId(u64);

impl RcId {
    pub(super) const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    pub(super) const fn bits(self) -> u64 {
        self.0
    }

    fn new(slot: u32, generation: u32) -> Self {
        Self((u64::from(generation) << 32) | u64::from(slot))
    }

    pub(super) fn slot(self) -> usize {
        self.0 as u32 as usize
    }

    pub(super) fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RcPayload {
    Arena(Value),
    Owned(OwnValue),
}

impl RcPayload {
    fn owned_bytes(&self) -> Result<u64, RcError> {
        match self {
            Self::Arena(_) => Ok(0),
            Self::Owned(value) => value.logical_size().map_err(|_| RcError::SizeOverflow),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum RcSetError {
    Borrowed {
        message: &'static str,
        value: RcPayload,
    },
    Quota(RcPayload),
    SharedQuota(RcPayload, Box<crate::BudgetExhausted>),
    SizeOverflow(RcPayload),
}

#[derive(Debug)]
pub(crate) enum RcError {
    InvalidHandle,
    Quota,
    SharedQuotaExceeded(Box<crate::BudgetExhausted>),
    SizeOverflow,
    CountOverflow,
    HandleOverflow,
    Allocation(TryReserveError),
}

#[derive(Debug)]
pub(crate) struct RcAllocError {
    pub error: RcError,
    pub payload: RcPayload,
}

impl RcError {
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
            Self::InvalidHandle => Error::at(ErrorKind::Runtime, position, "invalid ref handle"),
            Self::Quota => Error::at(ErrorKind::Resource, position, "RC heap quota exceeded"),
            Self::SharedQuotaExceeded(_) => unreachable!("shared budget detail is returned above"),
            Self::SizeOverflow => {
                Error::at(ErrorKind::Resource, position, "RC payload size overflow")
            }
            Self::CountOverflow => {
                Error::at(ErrorKind::Resource, position, "RC reference count overflow")
            }
            Self::HandleOverflow => Error::at(
                ErrorKind::Resource,
                position,
                "RC heap handle range exhausted",
            ),
            Self::Allocation(error) => Error::at(
                ErrorKind::Resource,
                position,
                format!("RC heap allocation failed: {error}"),
            ),
        }
    }
}

enum RcState {
    Free {
        next_free: Option<u32>,
    },
    Retired,
    Live {
        value: RefCell<RcPayload>,
        strong: Cell<usize>,
        weak: Cell<usize>,
        payload_bytes: Cell<u64>,
    },
    Dead {
        weak: Cell<usize>,
    },
}

struct RcSlot {
    generation: u32,
    pointee_type: TypeId,
    state: RcState,
}

pub(crate) struct RcHeap {
    slots: Vec<RcSlot>,
    free_head: Option<u32>,
    used_bytes: Cell<u64>,
    quota_bytes: u64,
    memory: MemoryAuthority,
}

impl RcHeap {
    #[cfg(test)]
    pub(super) fn new(quota_bytes: u64) -> Self {
        Self::with_memory_ledger(quota_bytes, MemoryAuthority::pools())
    }

    pub(super) fn with_memory_ledger(quota_bytes: u64, memory: MemoryAuthority) -> Self {
        Self {
            slots: Vec::new(),
            free_head: None,
            used_bytes: Cell::new(0),
            quota_bytes,
            memory,
        }
    }

    #[cfg(test)]
    pub(super) fn used_bytes(&self) -> u64 {
        self.used_bytes.get()
    }

    fn charge(&mut self, bytes: u64) -> Result<(), RcError> {
        // One authority decides: the shared ledger across the run, or this pool's
        // own quota. Never both, never neither.
        let next = self
            .used_bytes
            .get()
            .checked_add(bytes)
            .ok_or(RcError::Quota)?;
        match &self.memory {
            MemoryAuthority::Shared(ledger) => {
                ledger.try_charge(bytes).map_err(|error| {
                    RcError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
                })?;
            }
            MemoryAuthority::Pools if next > self.quota_bytes => {
                return Err(RcError::Quota);
            }
            MemoryAuthority::Pools => {}
        }
        self.used_bytes.set(next);
        Ok(())
    }

    fn refund(&mut self, bytes: u64) -> Result<(), RcError> {
        let next = self
            .used_bytes
            .get()
            .checked_sub(bytes)
            .ok_or(RcError::InvalidHandle)?;
        self.used_bytes.set(next);
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Only the real release point refunds, exactly once per allocation.
            // Refunding an uncharged amount is reported, not panicked.
            ledger.refund(bytes).map_err(|_| RcError::InvalidHandle)?;
        }
        Ok(())
    }

    fn live_slot(&self, id: RcId) -> Result<&RcSlot, RcError> {
        let slot = self.slots.get(id.slot()).ok_or(RcError::InvalidHandle)?;
        if slot.generation != id.generation() || !matches!(slot.state, RcState::Live { .. }) {
            return Err(RcError::InvalidHandle);
        }
        Ok(slot)
    }

    fn weak_slot(&self, id: RcId) -> Result<&RcSlot, RcError> {
        let slot = self.slots.get(id.slot()).ok_or(RcError::InvalidHandle)?;
        if slot.generation != id.generation()
            || !matches!(slot.state, RcState::Live { .. } | RcState::Dead { .. })
        {
            return Err(RcError::InvalidHandle);
        }
        Ok(slot)
    }

    #[cfg(test)]
    pub(super) fn alloc(&mut self, value: Value, pointee_type: TypeId) -> Result<RcId, RcError> {
        self.alloc_payload(RcPayload::Arena(value), pointee_type)
    }

    #[cfg(test)]
    pub(super) fn alloc_payload(
        &mut self,
        value: RcPayload,
        pointee_type: TypeId,
    ) -> Result<RcId, RcError> {
        self.try_alloc_payload(value, pointee_type)
            .map_err(|error| error.error)
    }

    pub(super) fn try_alloc_payload(
        &mut self,
        value: RcPayload,
        pointee_type: TypeId,
    ) -> Result<RcId, RcAllocError> {
        let mut value = Some(value);
        self.alloc_payload_inner(&mut value, pointee_type)
            .map_err(|error| RcAllocError {
                error,
                payload: value.expect("failed RC allocation must return its payload"),
            })
    }

    fn alloc_payload_inner(
        &mut self,
        value: &mut Option<RcPayload>,
        pointee_type: TypeId,
    ) -> Result<RcId, RcError> {
        let payload_bytes = value
            .as_ref()
            .expect("RC payload is present")
            .owned_bytes()?;
        let charge = LIVE_SLOT_BYTES
            .checked_add(payload_bytes)
            .ok_or(RcError::SizeOverflow)?;
        loop {
            if let Some(index) = self.free_head {
                let index = usize::try_from(index).map_err(|_| RcError::InvalidHandle)?;
                let handle = u32::try_from(index).map_err(|_| RcError::HandleOverflow)?;
                let (next_free, generation) = {
                    let slot = self.slots.get(index).ok_or(RcError::InvalidHandle)?;
                    let RcState::Free { next_free } = slot.state else {
                        return Err(RcError::InvalidHandle);
                    };
                    (next_free, slot.generation)
                };
                let Some(generation) = generation.checked_add(1) else {
                    let slot = &mut self.slots[index];
                    slot.state = RcState::Retired;
                    self.free_head = next_free;
                    continue;
                };
                self.charge(charge)?;
                let slot = &mut self.slots[index];
                slot.generation = generation;
                slot.pointee_type = pointee_type;
                slot.state = RcState::Live {
                    value: RefCell::new(value.take().expect("RC payload is present")),
                    strong: Cell::new(1),
                    weak: Cell::new(0),
                    payload_bytes: Cell::new(payload_bytes),
                };
                self.free_head = next_free;
                return Ok(RcId::new(handle, generation));
            }

            if self.slots.len() >= MAX_RC_SLOTS {
                return Err(RcError::Quota);
            }
            let index = self.slots.len();
            let handle = u32::try_from(index).map_err(|_| RcError::HandleOverflow)?;
            self.slots.try_reserve(1).map_err(RcError::Allocation)?;
            self.charge(charge)?;
            self.slots.push(RcSlot {
                generation: 1,
                pointee_type,
                state: RcState::Live {
                    value: RefCell::new(value.take().expect("RC payload is present")),
                    strong: Cell::new(1),
                    weak: Cell::new(0),
                    payload_bytes: Cell::new(payload_bytes),
                },
            });
            return Ok(RcId::new(handle, 1));
        }
    }

    pub(super) fn pointee_type(&self, id: RcId) -> Result<TypeId, RcError> {
        let slot = self.weak_slot(id)?;
        Ok(slot.pointee_type)
    }

    #[cfg(test)]
    pub(super) fn is_live(&self, id: RcId) -> bool {
        self.live_slot(id).is_ok()
    }

    pub(super) fn check_clone_ref(&self, id: RcId) -> Result<(), RcError> {
        let slot = self.live_slot(id)?;
        let RcState::Live { strong, .. } = &slot.state else {
            return Err(RcError::InvalidHandle);
        };
        strong
            .get()
            .checked_add(1)
            .map(|_| ())
            .ok_or(RcError::CountOverflow)
    }

    pub(super) fn check_clone_weak(&self, id: RcId) -> Result<(), RcError> {
        let slot = self.weak_slot(id)?;
        let weak = match &slot.state {
            RcState::Live { weak, .. } | RcState::Dead { weak } => weak,
            _ => return Err(RcError::InvalidHandle),
        };
        weak.get()
            .checked_add(1)
            .map(|_| ())
            .ok_or(RcError::CountOverflow)
    }

    pub(super) fn clone_ref(&mut self, id: RcId) -> Result<(), RcError> {
        let slot = self.live_slot(id)?;
        let RcState::Live { strong, .. } = &slot.state else {
            return Err(RcError::InvalidHandle);
        };
        strong.set(strong.get().checked_add(1).ok_or(RcError::CountOverflow)?);
        Ok(())
    }

    pub(super) fn clone_weak(&mut self, id: RcId) -> Result<(), RcError> {
        let slot = self.weak_slot(id)?;
        let weak = match &slot.state {
            RcState::Live { weak, .. } | RcState::Dead { weak } => weak,
            _ => return Err(RcError::InvalidHandle),
        };
        weak.set(weak.get().checked_add(1).ok_or(RcError::CountOverflow)?);
        Ok(())
    }

    pub(super) fn release_ref(&mut self, id: RcId) -> Result<Option<RcPayload>, RcError> {
        let slot = self.live_slot(id)?;
        let RcState::Live {
            value,
            strong,
            weak,
            payload_bytes,
        } = &slot.state
        else {
            return Err(RcError::InvalidHandle);
        };
        let next = strong.get().checked_sub(1).ok_or(RcError::InvalidHandle)?;
        strong.set(next);
        if next != 0 {
            return Ok(None);
        }
        let value = value.replace(RcPayload::Arena(Value::Int(0)));
        let weak_count = weak.get();
        let payload_bytes = payload_bytes.get();
        let index = id.slot();
        if weak_count == 0 {
            self.slots[index].state = RcState::Free {
                next_free: self.free_head,
            };
            self.free_head = Some(index as u32);
            self.refund(
                LIVE_SLOT_BYTES
                    .checked_add(payload_bytes)
                    .ok_or(RcError::SizeOverflow)?,
            )?;
        } else {
            self.slots[index].state = RcState::Dead {
                weak: Cell::new(weak_count),
            };
            self.refund(
                (LIVE_SLOT_BYTES - DEAD_SLOT_BYTES)
                    .checked_add(payload_bytes)
                    .ok_or(RcError::SizeOverflow)?,
            )?;
        }
        Ok(Some(value))
    }

    pub(super) fn release_weak(&mut self, id: RcId) -> Result<(), RcError> {
        let slot = self.weak_slot(id)?;
        let (weak, is_dead) = match &slot.state {
            RcState::Live { weak, .. } => (weak, false),
            RcState::Dead { weak } => (weak, true),
            _ => return Err(RcError::InvalidHandle),
        };
        let next = weak.get().checked_sub(1).ok_or(RcError::InvalidHandle)?;
        weak.set(next);
        if is_dead && next == 0 {
            let index = id.slot();
            self.slots[index].state = RcState::Free {
                next_free: self.free_head,
            };
            self.free_head = Some(index as u32);
            self.refund(DEAD_SLOT_BYTES)?;
        }
        Ok(())
    }

    pub(super) fn downgrade(&mut self, id: RcId) -> Result<(RcId, Option<RcPayload>), RcError> {
        let slot = self.live_slot(id)?;
        let RcState::Live { strong, weak, .. } = &slot.state else {
            return Err(RcError::InvalidHandle);
        };
        weak.set(weak.get().checked_add(1).ok_or(RcError::CountOverflow)?);
        let next = strong.get().checked_sub(1).ok_or(RcError::InvalidHandle)?;
        strong.set(next);
        if next != 0 {
            return Ok((id, None));
        }
        let RcState::Live {
            value,
            payload_bytes,
            ..
        } = &slot.state
        else {
            return Err(RcError::InvalidHandle);
        };
        let contained = value.replace(RcPayload::Arena(Value::Int(0)));
        let payload_bytes = payload_bytes.get();
        let index = id.slot();
        self.slots[index].state = RcState::Dead {
            weak: Cell::new(weak.get()),
        };
        self.refund(
            (LIVE_SLOT_BYTES - DEAD_SLOT_BYTES)
                .checked_add(payload_bytes)
                .ok_or(RcError::SizeOverflow)?,
        )?;
        Ok((id, Some(contained)))
    }

    pub(super) fn upgrade(&mut self, id: RcId) -> Result<Option<RcId>, RcError> {
        let slot = self.weak_slot(id)?;
        match &slot.state {
            RcState::Live { strong, weak, .. } => {
                strong.set(strong.get().checked_add(1).ok_or(RcError::CountOverflow)?);
                let next = weak.get().checked_sub(1).ok_or(RcError::InvalidHandle)?;
                weak.set(next);
                Ok(Some(id))
            }
            RcState::Dead { weak } => {
                let next = weak.get().checked_sub(1).ok_or(RcError::InvalidHandle)?;
                weak.set(next);
                if next == 0 {
                    let index = id.slot();
                    self.slots[index].state = RcState::Free {
                        next_free: self.free_head,
                    };
                    self.free_head = Some(index as u32);
                    self.refund(DEAD_SLOT_BYTES)?;
                }
                Ok(None)
            }
            _ => Err(RcError::InvalidHandle),
        }
    }

    pub(super) fn try_get(
        &self,
        id: RcId,
    ) -> Result<Result<Ref<'_, RcPayload>, &'static str>, RcError> {
        let slot = self.live_slot(id)?;
        let RcState::Live { value, .. } = &slot.state else {
            return Err(RcError::InvalidHandle);
        };
        Ok(value.try_borrow().map_err(|_| "ref is mutably borrowed"))
    }

    pub(super) fn try_set(
        &self,
        id: RcId,
        value: RcPayload,
    ) -> Result<Result<RcPayload, RcSetError>, RcError> {
        let index = id.slot();
        let slot = self.slots.get(index).ok_or(RcError::InvalidHandle)?;
        if slot.generation != id.generation() || !matches!(slot.state, RcState::Live { .. }) {
            return Err(RcError::InvalidHandle);
        }
        let RcState::Live {
            value: cell,
            payload_bytes,
            ..
        } = &slot.state
        else {
            return Err(RcError::InvalidHandle);
        };
        let new_bytes = match value.owned_bytes() {
            Ok(bytes) => bytes,
            Err(_) => return Ok(Err(RcSetError::SizeOverflow(value))),
        };
        let mut current = match cell.try_borrow_mut() {
            Ok(current) => current,
            Err(_) => {
                return Ok(Err(RcSetError::Borrowed {
                    message: "ref is already borrowed",
                    value,
                }));
            }
        };
        let old_payload_bytes = payload_bytes.get();
        let next = self
            .used_bytes
            .get()
            .checked_sub(old_payload_bytes)
            .and_then(|bytes| bytes.checked_add(new_bytes))
            .ok_or(RcError::Quota)?;
        let charged_increase = match &self.memory {
            // Only the shared ledger reserves before the swap, and only it can
            // reject with structured detail; a pool-only run checks its own quota.
            MemoryAuthority::Shared(ledger) if new_bytes > old_payload_bytes => {
                if let Err(error) = ledger.try_charge(new_bytes - old_payload_bytes) {
                    return Ok(Err(RcSetError::SharedQuota(
                        value,
                        Box::new(memory_detail(ledger, &error)),
                    )));
                }
                true
            }
            MemoryAuthority::Pools if next > self.quota_bytes => {
                return Ok(Err(RcSetError::Quota(value)));
            }
            _ => false,
        };
        let old = std::mem::replace(&mut *current, value);
        payload_bytes.set(new_bytes);
        drop(current);
        self.used_bytes.set(next);
        if let MemoryAuthority::Shared(ledger) = &self.memory
            && !charged_increase
            && old_payload_bytes > new_bytes
        {
            // Refunding an uncharged amount is reported, not panicked. The swap
            // already happened, so a report here fails the whole `set`.
            ledger
                .refund(old_payload_bytes - new_bytes)
                .map_err(|_| RcError::Quota)?;
        }
        Ok(Ok(old))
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
    use super::*;
    use crate::semantic::TypeId;

    fn arena(value: Value) -> RcPayload {
        RcPayload::Arena(value)
    }

    fn get(heap: &RcHeap, id: RcId) -> RcPayload {
        let guard = heap.try_get(id).unwrap().unwrap();
        (*guard).clone()
    }

    #[test]
    fn strong_count_controls_immediate_reclamation() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES);
        let id = heap.alloc(Value::Int(7), TypeId(0)).unwrap();
        heap.clone_ref(id).unwrap();

        assert_eq!(heap.release_ref(id).unwrap(), None);
        assert!(heap.is_live(id));
        assert_eq!(heap.release_ref(id).unwrap(), Some(arena(Value::Int(7))));
        assert!(!heap.is_live(id));
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn weak_downgrade_and_upgrade_preserve_liveness() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES * 2);
        let id = heap.alloc(Value::Int(9), TypeId(0)).unwrap();
        heap.clone_ref(id).unwrap();

        let (weak, contained) = heap.downgrade(id).unwrap();
        assert_eq!(contained, None);

        let upgraded = heap.upgrade(weak).unwrap().unwrap();
        assert_eq!(upgraded, id);
        assert_eq!(heap.used_bytes(), LIVE_SLOT_BYTES);
        assert_eq!(heap.release_ref(id).unwrap(), None);
        assert_eq!(
            heap.release_ref(upgraded).unwrap(),
            Some(arena(Value::Int(9)))
        );
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn final_downgrade_preserves_all_existing_weak_counts() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES);
        let id = heap.alloc(Value::Int(4), TypeId(0)).unwrap();
        heap.clone_ref(id).unwrap();
        let (first_weak, contained) = heap.downgrade(id).unwrap();
        assert_eq!(contained, None);
        let (second_weak, contained) = heap.downgrade(id).unwrap();
        assert_eq!(contained, Some(arena(Value::Int(4))));
        assert_eq!(heap.used_bytes(), DEAD_SLOT_BYTES);

        assert_eq!(heap.upgrade(first_weak).unwrap(), None);
        assert_eq!(heap.used_bytes(), DEAD_SLOT_BYTES);
        assert_eq!(heap.upgrade(second_weak).unwrap(), None);
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn last_weak_reference_reclaims_a_dead_slot() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES);
        let id = heap.alloc(Value::Int(3), TypeId(0)).unwrap();
        let (weak, contained) = heap.downgrade(id).unwrap();
        assert_eq!(contained, Some(arena(Value::Int(3))));
        assert_eq!(heap.used_bytes(), DEAD_SLOT_BYTES);
        assert_eq!(heap.upgrade(weak).unwrap(), None);
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn borrow_conflicts_are_values_not_panics() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES);
        let id = heap.alloc(Value::Int(1), TypeId(0)).unwrap();
        {
            let slot = &heap.slots[id.slot()];
            let RcState::Live { value, .. } = &slot.state else {
                panic!("expected live slot");
            };
            let _borrow = value.borrow_mut();
            assert!(matches!(
                heap.try_get(id),
                Ok(Err("ref is mutably borrowed"))
            ));
            assert!(matches!(
                heap.try_set(id, arena(Value::Int(2))).unwrap(),
                Err(RcSetError::Borrowed { message, value })
                    if message == "ref is already borrowed" && value == arena(Value::Int(2))
            ));
        }
        assert_eq!(get(&heap, id), arena(Value::Int(1)));
        assert_eq!(
            heap.try_set(id, arena(Value::Int(2))).unwrap(),
            Ok(arena(Value::Int(1)))
        );
        assert_eq!(get(&heap, id), arena(Value::Int(2)));
    }

    #[test]
    fn quota_failure_does_not_change_used_bytes() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES);
        let id = heap.alloc(Value::Int(1), TypeId(0)).unwrap();
        assert!(matches!(
            heap.alloc(Value::Int(2), TypeId(0)),
            Err(RcError::Quota)
        ));
        assert_eq!(heap.used_bytes(), LIVE_SLOT_BYTES);
        assert_eq!(get(&heap, id), arena(Value::Int(1)));
        assert_eq!(heap.release_ref(id).unwrap(), Some(arena(Value::Int(1))));
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn failed_allocation_returns_payload_for_cleanup() {
        let payload = RcPayload::Owned(OwnValue::Int(7));
        let mut heap = RcHeap::new(0);
        let error = heap
            .try_alloc_payload(payload.clone(), TypeId(0))
            .unwrap_err();
        assert!(matches!(error.error, RcError::Quota));
        assert_eq!(error.payload, payload);
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn generation_exhaustion_retires_the_slot() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES * 2);
        let first = heap.alloc(Value::Int(1), TypeId(0)).unwrap();
        let max = RcId::new(first.slot() as u32, u32::MAX);
        heap.slots[first.slot()].generation = u32::MAX;
        assert_eq!(heap.release_ref(max).unwrap(), Some(arena(Value::Int(1))));

        let second = heap.alloc(Value::Int(2), TypeId(0)).unwrap();
        assert_ne!(first.slot(), second.slot());
        assert!(matches!(heap.try_get(first), Err(RcError::InvalidHandle)));
        assert_eq!(get(&heap, second), arena(Value::Int(2)));
    }

    #[test]
    fn owned_payload_bytes_are_charged_and_refunded() {
        let value = OwnValue::Array {
            type_id: TypeId(1),
            items: vec![OwnValue::Int(1), OwnValue::Int(2)],
        };
        let payload_bytes = value.logical_size().unwrap();
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES + payload_bytes);
        let id = heap
            .alloc_payload(RcPayload::Owned(value.clone()), TypeId(1))
            .unwrap();
        assert_eq!(heap.used_bytes(), LIVE_SLOT_BYTES + payload_bytes);
        assert_eq!(heap.release_ref(id).unwrap(), Some(RcPayload::Owned(value)));
        assert_eq!(heap.used_bytes(), 0);
    }

    #[test]
    fn replacing_payload_updates_quota_atomically() {
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES + 8);
        let id = heap.alloc(Value::Int(1), TypeId(0)).unwrap();
        let owned = RcPayload::Owned(OwnValue::Int(7));
        assert_eq!(heap.try_set(id, owned).unwrap(), Ok(arena(Value::Int(1))));
        assert_eq!(heap.used_bytes(), LIVE_SLOT_BYTES + 8);

        let large = RcPayload::Owned(OwnValue::Str("x".repeat(32)));
        assert!(matches!(
            heap.try_set(id, large).unwrap(),
            Err(RcSetError::Quota(value))
                if value == RcPayload::Owned(OwnValue::Str("x".repeat(32)))
        ));
        assert_eq!(get(&heap, id), RcPayload::Owned(OwnValue::Int(7)));
        assert_eq!(heap.used_bytes(), LIVE_SLOT_BYTES + 8);

        assert_eq!(
            heap.try_set(id, arena(Value::Int(2))).unwrap(),
            Ok(RcPayload::Owned(OwnValue::Int(7)))
        );
        assert_eq!(heap.used_bytes(), LIVE_SLOT_BYTES);
        assert_eq!(heap.release_ref(id).unwrap(), Some(arena(Value::Int(2))));
    }

    #[test]
    fn final_downgrade_refunds_owned_payload_bytes() {
        let value = OwnValue::Int(5);
        let payload_bytes = value.logical_size().unwrap();
        let mut heap = RcHeap::new(LIVE_SLOT_BYTES + payload_bytes);
        let id = heap
            .alloc_payload(RcPayload::Owned(value.clone()), TypeId(0))
            .unwrap();
        let (weak, contained) = heap.downgrade(id).unwrap();
        assert_eq!(contained, Some(RcPayload::Owned(value)));
        assert_eq!(heap.used_bytes(), DEAD_SLOT_BYTES);
        assert_eq!(heap.upgrade(weak).unwrap(), None);
        assert_eq!(heap.used_bytes(), 0);
    }
}
