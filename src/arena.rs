//! A bounded arena for objects stored as value slots.
//!
//! Legacy arenas are append-only. V8 uses generation-checked object slots whose
//! allocations are owned by runtime scopes and reclaimed on scope exit.

use crate::budget::{
    BudgetDimension, BudgetExhausted, BudgetScope, BudgetScopeKind, MemoryAuthority,
    MemoryChargeError, MemoryLedger,
};
use crate::scope::{EXTERNAL_OWNER, ScopeError, ScopeOwnership};
use std::collections::TryReserveError;
use std::fmt;

const HEADER_BYTES: u64 = 16;
const SLOT_BYTES: u64 = 16;
const SCOPED_SLOT_BITS: u32 = 24;
const SCOPED_SLOT_MASK: u32 = (1u32 << SCOPED_SLOT_BITS) - 1;
const SCOPED_GENERATION_MASK: u32 = 0xff;

/// Stable index of an object in an [`Arena`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Handle(u32);

impl Handle {
    pub(crate) const fn from_index(index: u32) -> Self {
        Self(index)
    }

    pub(crate) const fn scoped(slot: u32, generation: u32) -> Self {
        Self((generation << SCOPED_SLOT_BITS) | (slot & SCOPED_SLOT_MASK))
    }

    pub(crate) const fn scoped_parts(self) -> (u32, u32) {
        (self.0 & SCOPED_SLOT_MASK, self.0 >> SCOPED_SLOT_BITS)
    }

    /// Returns the arena index represented by this handle.
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// Errors reported by arena sizing and allocation operations.
#[derive(Debug)]
pub enum ArenaError {
    SizeOverflow,
    QuotaExceeded,
    SharedQuotaExceeded(Box<crate::BudgetExhausted>),
    HandleOverflow,
    StageMismatch,
    Allocation(TryReserveError),
    StaleReservation,
}

impl fmt::Display for ArenaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SizeOverflow => f.write_str("arena logical size overflow"),
            Self::QuotaExceeded => f.write_str("arena quota exceeded"),
            Self::SharedQuotaExceeded(_) => f.write_str("shared memory budget exhausted"),
            Self::HandleOverflow => f.write_str("arena handle range exhausted"),
            Self::StageMismatch => f.write_str("staged objects do not match preflight"),
            Self::Allocation(error) => write!(f, "arena allocation failed: {error}"),
            Self::StaleReservation => f.write_str("arena reservation is stale"),
        }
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

impl std::error::Error for ArenaError {}

impl From<ScopeError> for ArenaError {
    fn from(error: ScopeError) -> Self {
        match error {
            ScopeError::InvalidDepth | ScopeError::InvalidOwner | ScopeError::InvalidSlot => {
                Self::StaleReservation
            }
            ScopeError::Overflow => Self::HandleOverflow,
            ScopeError::Allocation(error) => Self::Allocation(error),
        }
    }
}

/// Computes the charged bytes for an object containing `slot_count` values.
pub fn logical_size_by_slots(slot_count: usize) -> Result<u64, ArenaError> {
    let slots = u64::try_from(slot_count).map_err(|_| ArenaError::SizeOverflow)?;
    HEADER_BYTES
        .checked_add(
            slots
                .checked_mul(SLOT_BYTES)
                .ok_or(ArenaError::SizeOverflow)?,
        )
        .ok_or(ArenaError::SizeOverflow)
}

/// A checked allocation plan. Objects can be appended to the plan and then
/// atomically committed to the arena.
pub struct ArenaStage<T> {
    slots: Vec<usize>,
    objects: Vec<Vec<T>>,
    charged_bytes: u64,
    base_len: usize,
    base_used_bytes: u64,
}

struct LegacyArena<T> {
    objects: Vec<Vec<T>>,
    used_bytes: u64,
    quota_bytes: u64,
    max_handle: u32,
}

struct ObjectSlot<T> {
    value: Option<Vec<T>>,
    generation: u32,
    bytes: u64,
}

struct ObjectSlab<T> {
    slots: Vec<ObjectSlot<T>>,
    free_slots: Vec<u32>,
    live_objects: usize,
    used_bytes: u64,
    quota_bytes: u64,
    max_slot: u32,
    ownership: ScopeOwnership,
    memory: MemoryAuthority,
}

/// An object arena. V1-V7 use the append-only legacy representation; V8 uses
/// scoped, generation-checked slots behind the same interface.
pub struct Arena<T> {
    legacy: LegacyArena<T>,
    slab: ObjectSlab<T>,
    scoped: bool,
    memory: MemoryAuthority,
}

impl<T> Arena<T> {
    pub fn new(quota_bytes: u64) -> Self {
        Self::with_max_handle(quota_bytes, u32::MAX)
    }

    pub fn with_max_handle(quota_bytes: u64, max_handle: u32) -> Self {
        Self {
            legacy: LegacyArena {
                objects: Vec::new(),
                used_bytes: 0,
                quota_bytes,
                max_handle,
            },
            slab: ObjectSlab::new(
                quota_bytes,
                max_handle.min(SCOPED_SLOT_MASK),
                MemoryAuthority::pools(),
            ),
            scoped: false,
            memory: MemoryAuthority::pools(),
        }
    }

    pub fn new_scoped(quota_bytes: u64) -> Self {
        Self {
            legacy: LegacyArena {
                objects: Vec::new(),
                used_bytes: 0,
                quota_bytes,
                max_handle: u32::MAX,
            },
            slab: ObjectSlab::new(quota_bytes, SCOPED_SLOT_MASK, MemoryAuthority::pools()),
            scoped: true,
            memory: MemoryAuthority::pools(),
        }
    }

    pub(crate) fn with_memory_ledger(mut self, memory: MemoryAuthority) -> Self {
        self.slab.memory = memory.clone();
        self.memory = memory;
        self
    }

    pub fn is_scoped(&self) -> bool {
        self.scoped
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        if self.scoped {
            self.slab.live_objects
        } else {
            self.legacy.objects.len()
        }
    }

    #[cfg(test)]
    pub fn used_bytes(&self) -> u64 {
        if self.scoped {
            self.slab.used_bytes
        } else {
            self.legacy.used_bytes
        }
    }

    pub fn check_allocation(
        &self,
        object_count: usize,
        slot_count: usize,
    ) -> Result<(), ArenaError> {
        if self.scoped {
            return self.slab.check_allocation(object_count, slot_count);
        }
        let objects = u64::try_from(object_count).map_err(|_| ArenaError::HandleOverflow)?;
        let slots = u64::try_from(slot_count).map_err(|_| ArenaError::SizeOverflow)?;
        let charged_bytes = objects
            .checked_mul(HEADER_BYTES)
            .and_then(|bytes| {
                slots
                    .checked_mul(SLOT_BYTES)
                    .and_then(|slots| bytes.checked_add(slots))
            })
            .ok_or(ArenaError::SizeOverflow)?;
        let total = self
            .legacy
            .used_bytes
            .checked_add(charged_bytes)
            .ok_or(ArenaError::SizeOverflow)?;
        if total > self.legacy.quota_bytes {
            return Err(ArenaError::QuotaExceeded);
        }
        let count =
            u64::try_from(self.legacy.objects.len()).map_err(|_| ArenaError::HandleOverflow)?;
        if objects > 0 {
            let last = count
                .checked_add(objects - 1)
                .ok_or(ArenaError::HandleOverflow)?;
            if last > u64::from(self.legacy.max_handle) {
                return Err(ArenaError::HandleOverflow);
            }
        }
        Ok(())
    }

    pub fn preflight(&self, slot_counts: &[usize]) -> Result<ArenaStage<T>, ArenaError> {
        let mut charged_bytes = 0u64;
        for &slots in slot_counts {
            charged_bytes = charged_bytes
                .checked_add(logical_size_by_slots(slots)?)
                .ok_or(ArenaError::SizeOverflow)?;
        }
        let (used_bytes, quota_bytes, base_len) = if self.scoped {
            (
                self.slab.used_bytes,
                self.slab.quota_bytes,
                self.slab.slots.len(),
            )
        } else {
            (
                self.legacy.used_bytes,
                self.legacy.quota_bytes,
                self.legacy.objects.len(),
            )
        };
        let total = used_bytes
            .checked_add(charged_bytes)
            .ok_or(ArenaError::SizeOverflow)?;
        // One authority per run: the shared ledger reserves, or each pool checks
        // its own quota. Never both, never neither.
        match &self.memory {
            // Preflight so the caller can report exhaustion before staging.
            MemoryAuthority::Shared(ledger) => {
                ledger.would_charge(charged_bytes).map_err(|error| {
                    ArenaError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
                })?
            }
            MemoryAuthority::Pools if total > quota_bytes => {
                return Err(ArenaError::QuotaExceeded);
            }
            MemoryAuthority::Pools => {}
        }
        if self.scoped {
            self.slab.check_handles(slot_counts.len())?;
        } else {
            let count = u64::try_from(base_len).map_err(|_| ArenaError::HandleOverflow)?;
            let batch_count =
                u64::try_from(slot_counts.len()).map_err(|_| ArenaError::HandleOverflow)?;
            if batch_count > 0 {
                let last = count
                    .checked_add(batch_count - 1)
                    .ok_or(ArenaError::HandleOverflow)?;
                if last > u64::from(self.legacy.max_handle) {
                    return Err(ArenaError::HandleOverflow);
                }
            }
        }
        let mut slots = Vec::new();
        slots
            .try_reserve(slot_counts.len())
            .map_err(ArenaError::Allocation)?;
        slots.extend_from_slice(slot_counts);
        Ok(ArenaStage {
            slots,
            objects: Vec::new(),
            charged_bytes,
            base_len,
            base_used_bytes: used_bytes,
        })
    }

    pub fn reserve_stage_objects(
        stage: &mut ArenaStage<T>,
        count: usize,
    ) -> Result<(), ArenaError> {
        stage
            .objects
            .try_reserve(count)
            .map_err(ArenaError::Allocation)
    }

    pub fn stage_object(stage: &mut ArenaStage<T>, object: Vec<T>) -> Result<(), ArenaError> {
        let expected = stage
            .slots
            .get(stage.objects.len())
            .ok_or(ArenaError::StageMismatch)?;
        if object.len() != *expected {
            return Err(ArenaError::StageMismatch);
        }
        stage
            .objects
            .try_reserve(1)
            .map_err(ArenaError::Allocation)?;
        stage.objects.push(object);
        Ok(())
    }

    pub fn commit(&mut self, stage: ArenaStage<T>) -> Result<Vec<Handle>, ArenaError> {
        if self.scoped {
            return self.slab.commit(stage);
        }
        if stage.base_len != self.legacy.objects.len()
            || stage.base_used_bytes != self.legacy.used_bytes
        {
            return Err(ArenaError::StaleReservation);
        }
        if stage.objects.len() != stage.slots.len() {
            return Err(ArenaError::StageMismatch);
        }
        for (object, &slots) in stage.objects.iter().zip(&stage.slots) {
            if object.len() != slots {
                return Err(ArenaError::StageMismatch);
            }
        }
        let total_bytes = self
            .legacy
            .used_bytes
            .checked_add(stage.charged_bytes)
            .ok_or(ArenaError::SizeOverflow)?;
        // The shared ledger is the single authority once attached: it already
        // enforces this ceiling against the whole run, so a duplicate per-pool
        // check would only mask the structured exhaustion report.
        if self.memory.is_pools() && total_bytes > self.legacy.quota_bytes {
            return Err(ArenaError::QuotaExceeded);
        }
        let first =
            u32::try_from(self.legacy.objects.len()).map_err(|_| ArenaError::HandleOverflow)?;
        if !stage.objects.is_empty() {
            let last = u64::from(first)
                .checked_add(
                    u64::try_from(stage.objects.len() - 1)
                        .map_err(|_| ArenaError::HandleOverflow)?,
                )
                .ok_or(ArenaError::HandleOverflow)?;
            if last > u64::from(self.legacy.max_handle) {
                return Err(ArenaError::HandleOverflow);
            }
        }
        let first = usize::try_from(first).map_err(|_| ArenaError::HandleOverflow)?;
        let mut handles = Vec::new();
        handles
            .try_reserve(stage.objects.len())
            .map_err(ArenaError::Allocation)?;
        for offset in 0..stage.objects.len() {
            let index = first
                .checked_add(offset)
                .ok_or(ArenaError::HandleOverflow)?;
            handles.push(Handle(
                u32::try_from(index).map_err(|_| ArenaError::HandleOverflow)?,
            ));
        }
        self.legacy
            .objects
            .try_reserve(stage.objects.len())
            .map_err(ArenaError::Allocation)?;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Charged only after every fallible reserve, so a failure cannot
            // leave a charge committed without the objects it belongs to.
            ledger.try_charge(stage.charged_bytes).map_err(|error| {
                ArenaError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
            })?;
        }
        self.legacy.objects.extend(stage.objects);
        self.legacy.used_bytes = total_bytes;
        Ok(handles)
    }

    pub fn get(&self, handle: Handle) -> Option<&[T]> {
        if self.scoped {
            self.slab.get(handle)
        } else {
            self.legacy
                .objects
                .get(usize::try_from(handle.0).ok()?)
                .map(Vec::as_slice)
        }
    }

    pub fn get_mut(&mut self, handle: Handle) -> Option<&mut [T]> {
        if self.scoped {
            self.slab.get_mut(handle)
        } else {
            self.legacy
                .objects
                .get_mut(usize::try_from(handle.0).ok()?)
                .map(Vec::as_mut_slice)
        }
    }

    pub fn push_scope(&mut self) -> Result<u64, ArenaError> {
        if self.scoped {
            self.slab.ownership.push_scope().map_err(Into::into)
        } else {
            Ok(0)
        }
    }

    pub fn current_owner(&self) -> u64 {
        if self.scoped {
            self.slab.ownership.current_owner()
        } else {
            0
        }
    }

    pub fn depth(&self) -> usize {
        if self.scoped {
            self.slab.ownership.depth()
        } else {
            1
        }
    }

    pub fn exit_scope(&mut self) -> Result<(), ArenaError> {
        if self.scoped {
            self.slab.exit_scope()
        } else {
            Ok(())
        }
    }

    pub fn unwind_to(&mut self, depth: usize) -> Result<(), ArenaError> {
        if self.scoped {
            self.slab.unwind_to(depth)
        } else {
            Ok(())
        }
    }

    pub fn transfer_object(&mut self, handle: Handle, target: u64) -> Result<(), ArenaError> {
        if self.scoped {
            self.slab.transfer_object(handle, target)
        } else {
            Ok(())
        }
    }

    pub fn take_external_object(&mut self, handle: Handle) -> Result<Vec<T>, ArenaError> {
        if self.scoped {
            self.slab.take_external_object(handle)
        } else {
            Err(ArenaError::StaleReservation)
        }
    }
}

impl<T> ObjectSlab<T> {
    fn new(quota_bytes: u64, max_slot: u32, memory: MemoryAuthority) -> Self {
        Self {
            slots: Vec::new(),
            free_slots: Vec::new(),
            live_objects: 0,
            used_bytes: 0,
            quota_bytes,
            max_slot,
            ownership: ScopeOwnership::new(),
            memory,
        }
    }

    fn check_handles(&self, object_count: usize) -> Result<(), ArenaError> {
        let reusable = self.free_slots.len().min(object_count);
        let additional = object_count - reusable;
        if additional == 0 {
            return Ok(());
        }
        let base = u64::try_from(self.slots.len()).map_err(|_| ArenaError::HandleOverflow)?;
        let last = base
            .checked_add(u64::try_from(additional).map_err(|_| ArenaError::HandleOverflow)? - 1)
            .ok_or(ArenaError::HandleOverflow)?;
        if last > u64::from(self.max_slot) {
            return Err(ArenaError::HandleOverflow);
        }
        Ok(())
    }

    fn check_allocation(&self, object_count: usize, slot_count: usize) -> Result<(), ArenaError> {
        let objects = u64::try_from(object_count).map_err(|_| ArenaError::HandleOverflow)?;
        let slots = u64::try_from(slot_count).map_err(|_| ArenaError::SizeOverflow)?;
        let charged_bytes = objects
            .checked_mul(HEADER_BYTES)
            .and_then(|bytes| {
                slots
                    .checked_mul(SLOT_BYTES)
                    .and_then(|slots| bytes.checked_add(slots))
            })
            .ok_or(ArenaError::SizeOverflow)?;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // Preflight against the shared ledger without committing the charge.
            ledger.would_charge(charged_bytes).map_err(|error| {
                ArenaError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
            })?;
            return self.check_handles(object_count);
        }
        let total = self
            .used_bytes
            .checked_add(charged_bytes)
            .ok_or(ArenaError::SizeOverflow)?;
        if total > self.quota_bytes {
            return Err(ArenaError::QuotaExceeded);
        }
        self.check_handles(object_count)
    }

    fn commit(&mut self, stage: ArenaStage<T>) -> Result<Vec<Handle>, ArenaError> {
        if stage.base_len != self.slots.len() || stage.base_used_bytes != self.used_bytes {
            return Err(ArenaError::StaleReservation);
        }
        if stage.objects.len() != stage.slots.len() {
            return Err(ArenaError::StageMismatch);
        }
        for (object, &slots) in stage.objects.iter().zip(&stage.slots) {
            if object.len() != slots {
                return Err(ArenaError::StageMismatch);
            }
        }
        let total_bytes = self
            .used_bytes
            .checked_add(stage.charged_bytes)
            .ok_or(ArenaError::SizeOverflow)?;
        if self.memory.is_pools() && total_bytes > self.quota_bytes {
            return Err(ArenaError::QuotaExceeded);
        }
        // Preflight so a rejection happens before any slot is touched.
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            ledger.would_charge(stage.charged_bytes).map_err(|error| {
                ArenaError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
            })?;
        }
        let additional = stage.objects.len().saturating_sub(self.free_slots.len());
        self.slots
            .try_reserve(additional)
            .map_err(ArenaError::Allocation)?;
        let next_slots = self
            .slots
            .len()
            .checked_add(additional)
            .ok_or(ArenaError::HandleOverflow)?;
        self.ownership
            .resize_slots(next_slots)
            .map_err(ArenaError::from)?;
        self.ownership
            .reserve_current(stage.objects.len())
            .map_err(ArenaError::from)?;
        let mut handles = Vec::new();
        handles
            .try_reserve(stage.objects.len())
            .map_err(ArenaError::Allocation)?;
        for (object, &slot_count) in stage.objects.into_iter().zip(&stage.slots) {
            let reused = self.free_slots.pop();
            let slot = if let Some(slot) = reused {
                slot
            } else {
                let slot =
                    u32::try_from(self.slots.len()).map_err(|_| ArenaError::HandleOverflow)?;
                if slot > self.max_slot {
                    return Err(ArenaError::HandleOverflow);
                }
                self.slots.push(ObjectSlot {
                    value: None,
                    generation: 1,
                    bytes: 0,
                });
                slot
            };
            let entry =
                &mut self.slots[usize::try_from(slot).map_err(|_| ArenaError::HandleOverflow)?];
            let generation = if reused.is_some() {
                entry.generation
            } else {
                1
            };
            if generation == 0 {
                return Err(ArenaError::HandleOverflow);
            }
            let bytes = logical_size_by_slots(slot_count)?;
            self.ownership.record(slot).map_err(ArenaError::from)?;
            entry.value = Some(object);
            entry.bytes = bytes;
            self.live_objects += 1;
            handles.push(Handle::scoped(slot, generation));
        }
        self.used_bytes = total_bytes;
        // Committed last, exactly where the pool's own byte count is, so a
        // failure anywhere above leaves both untouched.
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            ledger.try_charge(stage.charged_bytes).map_err(|error| {
                ArenaError::SharedQuotaExceeded(Box::new(memory_detail(ledger, &error)))
            })?;
        }
        Ok(handles)
    }

    fn get(&self, handle: Handle) -> Option<&[T]> {
        let (slot, generation) = handle.scoped_parts();
        let entry = self.slots.get(usize::try_from(slot).ok()?)?;
        if entry.generation != generation {
            return None;
        }
        entry.value.as_deref()
    }

    fn get_mut(&mut self, handle: Handle) -> Option<&mut [T]> {
        let (slot, generation) = handle.scoped_parts();
        let entry = self.slots.get_mut(usize::try_from(slot).ok()?)?;
        if entry.generation != generation {
            return None;
        }
        entry.value.as_deref_mut()
    }

    fn free_allocations(&mut self, allocations: Vec<u32>) -> Result<(), ArenaError> {
        // Each slot is already taken apart here, so refunding inside the same
        // pass adds no extra traversal: the sweep is O(allocations) either way
        // and the refund is fused with the teardown it belongs to.
        for slot in allocations {
            let index = usize::try_from(slot).map_err(|_| ArenaError::HandleOverflow)?;
            let entry = self
                .slots
                .get_mut(index)
                .ok_or(ArenaError::StaleReservation)?;
            let object = entry.value.take().ok_or(ArenaError::StaleReservation)?;
            let bytes = entry.bytes;
            self.used_bytes = self
                .used_bytes
                .checked_sub(bytes)
                .ok_or(ArenaError::StaleReservation)?;
            if let MemoryAuthority::Shared(ledger) = &self.memory {
                // Refunding an uncharged amount is reported, not panicked, and the
                // refund sits directly beside the pool decrement so no fallible
                // step can leave the two counters diverged.
                ledger
                    .refund(bytes)
                    .map_err(|_| ArenaError::StaleReservation)?;
            }
            entry.bytes = 0;
            entry.generation = entry.generation.wrapping_add(1) & SCOPED_GENERATION_MASK;
            self.live_objects = self
                .live_objects
                .checked_sub(1)
                .ok_or(ArenaError::StaleReservation)?;
            if entry.generation != 0 {
                self.free_slots.push(slot);
            }
            drop(object);
        }
        Ok(())
    }

    fn exit_scope(&mut self) -> Result<(), ArenaError> {
        let count = self.ownership.current_allocations().len();
        self.free_slots
            .try_reserve(count)
            .map_err(ArenaError::Allocation)?;
        let allocations = self.ownership.pop_scope().map_err(ArenaError::from)?;
        self.free_allocations(allocations)
    }

    fn unwind_to(&mut self, depth: usize) -> Result<(), ArenaError> {
        let count = self.ownership.allocation_count_from(depth);
        self.free_slots
            .try_reserve(count)
            .map_err(ArenaError::Allocation)?;
        let batches = self.ownership.unwind_to(depth).map_err(ArenaError::from)?;
        for allocations in batches {
            self.free_allocations(allocations)?;
        }
        Ok(())
    }

    fn transfer_object(&mut self, handle: Handle, target: u64) -> Result<(), ArenaError> {
        let (slot, generation) = handle.scoped_parts();
        let entry = self
            .slots
            .get(usize::try_from(slot).map_err(|_| ArenaError::HandleOverflow)?)
            .ok_or(ArenaError::StaleReservation)?;
        if entry.generation != generation || entry.value.is_none() {
            return Err(ArenaError::StaleReservation);
        }
        self.ownership.transfer(slot, target).map_err(Into::into)
    }

    fn take_external_object(&mut self, handle: Handle) -> Result<Vec<T>, ArenaError> {
        let (slot, generation) = handle.scoped_parts();
        if self.ownership.owner(slot) != Some(EXTERNAL_OWNER) {
            return Err(ArenaError::StaleReservation);
        }
        self.free_slots
            .try_reserve(1)
            .map_err(ArenaError::Allocation)?;
        let index = usize::try_from(slot).map_err(|_| ArenaError::HandleOverflow)?;
        let entry = self
            .slots
            .get_mut(index)
            .ok_or(ArenaError::StaleReservation)?;
        if entry.generation != generation || entry.value.is_none() {
            return Err(ArenaError::StaleReservation);
        }
        self.ownership.clear_slot(slot).map_err(ArenaError::from)?;
        let object = entry.value.take().ok_or(ArenaError::StaleReservation)?;
        let bytes = entry.bytes;
        self.used_bytes = self
            .used_bytes
            .checked_sub(bytes)
            .ok_or(ArenaError::StaleReservation)?;
        if let MemoryAuthority::Shared(ledger) = &self.memory {
            // This is a real release point, exactly like scope teardown: an
            // externally owned object leaving its owner must return its bytes.
            // Missing it here silently drained the run total on every release of
            // a ref-held aggregate. Refunding an uncharged amount is reported, not
            // panicked, and the refund sits directly beside the pool decrement so
            // no fallible step can leave the two counters diverged.
            ledger
                .refund(bytes)
                .map_err(|_| ArenaError::StaleReservation)?;
        }
        entry.bytes = 0;
        entry.generation = entry.generation.wrapping_add(1) & SCOPED_GENERATION_MASK;
        self.live_objects = self
            .live_objects
            .checked_sub(1)
            .ok_or(ArenaError::StaleReservation)?;
        if entry.generation != 0 {
            self.free_slots.push(slot);
        }
        Ok(object)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_charges_header() {
        assert_eq!(logical_size_by_slots(0).unwrap(), 16);
        let mut arena = Arena::<u8>::new(16);
        let mut stage = arena.preflight(&[0]).unwrap();
        Arena::stage_object(&mut stage, vec![]).unwrap();
        assert_eq!(arena.commit(stage).unwrap(), vec![Handle(0)]);
        assert_eq!(arena.used_bytes(), 16);
    }

    #[test]
    fn check_allocation_enforces_quota_and_handle_range() {
        let arena = Arena::<u8>::new(48);
        arena.check_allocation(1, 2).unwrap();
        assert!(matches!(
            arena.check_allocation(1, 3),
            Err(ArenaError::QuotaExceeded)
        ));
        let arena = Arena::<u8>::with_max_handle(48, 0);
        arena.check_allocation(1, 2).unwrap();
        assert!(matches!(
            arena.check_allocation(2, 0),
            Err(ArenaError::HandleOverflow)
        ));
    }

    #[test]
    fn quota_boundary_and_failure_are_atomic() {
        let mut arena = Arena::<u8>::new(48);
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![1, 2]).unwrap();
        arena.commit(stage).unwrap();
        assert!(matches!(
            arena.preflight(&[0]),
            Err(ArenaError::QuotaExceeded)
        ));
        assert_eq!((arena.len(), arena.used_bytes()), (1, 48));
    }

    #[test]
    fn handle_limit_is_checked_in_preflight() {
        let arena = Arena::<u8>::with_max_handle(100, 0);
        arena.preflight(&[0]).unwrap();
        assert!(matches!(
            arena.preflight(&[0, 0]),
            Err(ArenaError::HandleOverflow)
        ));
    }

    #[test]
    fn checked_size_overflow() {
        assert!(matches!(
            logical_size_by_slots(usize::MAX),
            Err(ArenaError::SizeOverflow)
        ));
    }

    #[test]
    fn stage_commit_batch_and_invalid_handle() {
        let mut arena = Arena::<i32>::new(100);
        let mut stage = arena.preflight(&[1, 2]).unwrap();
        Arena::stage_object(&mut stage, vec![7]).unwrap();
        Arena::stage_object(&mut stage, vec![8, 9]).unwrap();
        let handles = arena.commit(stage).unwrap();
        assert_eq!(handles, vec![Handle(0), Handle(1)]);
        assert_eq!(arena.get(handles[1]), Some(&[8, 9][..]));
        assert_eq!(arena.get(Handle(2)), None);
    }

    #[test]
    fn failed_stage_does_not_mutate_arena() {
        let mut arena = Arena::<u8>::new(64);
        let mut stage = arena.preflight(&[1]).unwrap();
        assert!(matches!(
            Arena::stage_object(&mut stage, vec![]),
            Err(ArenaError::StageMismatch)
        ));
        assert_eq!((arena.len(), arena.used_bytes()), (0, 0));
        assert!(matches!(
            arena.commit(stage),
            Err(ArenaError::StageMismatch)
        ));
        assert_eq!((arena.len(), arena.used_bytes()), (0, 0));
    }

    #[test]
    fn scoped_objects_refund_and_reuse_slots_with_new_generations() {
        let mut arena = Arena::<i32>::new_scoped(64);
        arena.push_scope().unwrap();
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![1, 2]).unwrap();
        let old = arena.commit(stage).unwrap()[0];
        assert_eq!(arena.used_bytes(), 48);
        arena.exit_scope().unwrap();
        assert_eq!(arena.used_bytes(), 0);
        assert_eq!(arena.get(old), None);

        arena.push_scope().unwrap();
        let mut stage = arena.preflight(&[1]).unwrap();
        Arena::stage_object(&mut stage, vec![3]).unwrap();
        let new = arena.commit(stage).unwrap()[0];
        assert_ne!(new, old);
        assert_eq!(new.scoped_parts().0, old.scoped_parts().0);
        assert_eq!(arena.get(old), None);
        assert_eq!(arena.get(new), Some(&[3][..]));
        assert_eq!(arena.used_bytes(), 32);
    }

    #[test]
    fn scoped_object_transfer_preserves_only_the_target_owner() {
        let mut arena = Arena::<i32>::new_scoped(64);
        let root = arena.current_owner();
        arena.push_scope().unwrap();
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![4, 5]).unwrap();
        let handle = arena.commit(stage).unwrap()[0];
        arena.transfer_object(handle, root).unwrap();
        arena.exit_scope().unwrap();
        assert_eq!(arena.get(handle), Some(&[4, 5][..]));
        assert_eq!(arena.used_bytes(), 48);

        arena.push_scope().unwrap();
        arena
            .transfer_object(handle, arena.current_owner())
            .unwrap();
        arena.exit_scope().unwrap();
        assert_eq!(arena.get(handle), None);
        assert_eq!(arena.used_bytes(), 0);
    }

    #[test]
    fn scoped_external_objects_are_reclaimed_on_payload_release() {
        let mut arena = Arena::<i32>::new_scoped(64);
        arena.push_scope().unwrap();
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![6, 7]).unwrap();
        let handle = arena.commit(stage).unwrap()[0];
        arena.transfer_object(handle, EXTERNAL_OWNER).unwrap();
        arena.exit_scope().unwrap();
        assert_eq!(arena.get(handle), Some(&[6, 7][..]));
        assert_eq!(arena.take_external_object(handle).unwrap(), vec![6, 7]);
        assert_eq!(arena.get(handle), None);
        assert_eq!(arena.used_bytes(), 0);
    }

    #[test]
    fn scoped_external_release_also_refunds_the_shared_ledger() {
        // An externally owned object leaving its owner is a real release point.
        // The pool teardown test covers the count but not the run total, which is
        // how a ref-held aggregate could silently drain the shared budget.
        use crate::budget::BudgetPool;
        let ledger = crate::budget::MemoryLedger::new(BudgetPool { soft: 64, hard: 64 });
        let mut arena = Arena::<i32>::new_scoped(64)
            .with_memory_ledger(crate::budget::MemoryAuthority::shared(ledger.clone()));
        arena.push_scope().unwrap();
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![6, 7]).unwrap();
        let handle = arena.commit(stage).unwrap()[0];
        arena.transfer_object(handle, EXTERNAL_OWNER).unwrap();
        arena.exit_scope().unwrap();
        assert_eq!(arena.take_external_object(handle).unwrap(), vec![6, 7]);
        assert_eq!(arena.used_bytes(), 0);
        // The ledger must be empty again, or the next allocation would start
        // from a phantom balance that the pool count never sees.
        assert_eq!(ledger.used(), 0);
    }

    #[test]
    fn scoped_quota_failure_does_not_mutate_live_objects() {
        let mut arena = Arena::<i32>::new_scoped(48);
        arena.push_scope().unwrap();
        let mut stage = arena.preflight(&[2]).unwrap();
        Arena::stage_object(&mut stage, vec![1, 2]).unwrap();
        let handle = arena.commit(stage).unwrap()[0];
        assert!(matches!(
            arena.preflight(&[0]),
            Err(ArenaError::QuotaExceeded)
        ));
        assert_eq!(arena.len(), 1);
        assert_eq!(arena.used_bytes(), 48);
        assert_eq!(arena.get(handle), Some(&[1, 2][..]));
    }
}
