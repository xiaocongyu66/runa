//! Safe, generation-checked storage for host-owned values.
//!
//! A [`HostSlab`] owns its values and exposes only opaque, type-scoped handles.
//! Its limit is a logical byte quota for live slots, not a cap on allocator
//! metadata or retained vector capacity.

use std::collections::TryReserveError;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::mem::size_of;

const DEFAULT_LIMIT_BYTES: u64 = 1024 * 1024;
const NO_FREE_SLOT: usize = usize::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlotState {
    Free,
    Occupied,
    Retired,
}

#[derive(Clone, Copy)]
struct SlotHeader {
    generation: u64,
    next_free: usize,
    state: SlotState,
}

struct Slot<T> {
    header: SlotHeader,
    value: Option<T>,
}

/// Opaque identity for one live slot in a [`HostSlab<T>`].
///
/// The handle is copyable, but copying it does not create another owned value.
/// `T` is part of the handle's type, preventing use with a slab for a different
/// value type. Index and generation fields are private.
pub struct HostHandle<T> {
    index: u32,
    generation: u64,
    marker: PhantomData<fn() -> T>,
}

impl<T> Copy for HostHandle<T> {}

impl<T> Clone for HostHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> PartialEq for HostHandle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}

impl<T> Eq for HostHandle<T> {}

impl<T> Hash for HostHandle<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.index.hash(state);
        self.generation.hash(state);
    }
}

impl<T> fmt::Debug for HostHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostHandle")
            .field("index", &self.index)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// Errors reported by [`HostSlab`] operations.
#[derive(Debug)]
pub enum HostSlabError {
    /// Logical byte arithmetic overflowed.
    SizeOverflow,
    /// Adding the slot would exceed the configured byte quota.
    QuotaExceeded,
    /// A new slot index cannot be represented by a handle.
    HandleOverflow,
    /// The backing vector could not reserve capacity.
    Allocation(TryReserveError),
    /// The handle is out of range, released, retired, or from an old generation.
    StaleHandle,
}

impl fmt::Display for HostSlabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SizeOverflow => f.write_str("host slab size arithmetic overflow"),
            Self::QuotaExceeded => f.write_str("host slab byte quota exceeded"),
            Self::HandleOverflow => f.write_str("host slab handle index range exhausted"),
            Self::Allocation(error) => write!(f, "host slab allocation failed: {error}"),
            Self::StaleHandle => f.write_str("host slab handle is stale"),
        }
    }
}

impl std::error::Error for HostSlabError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Allocation(error) => Some(error),
            _ => None,
        }
    }
}

/// A bounded slab of host-owned values with generation-checked handles.
///
/// Each live slot charges `size_of::<SlotHeader>() + size_of::<T>()` logical
/// bytes. Zero-sized values therefore still consume the header charge. Fresh
/// slots start at generation zero; each reuse increments the generation. When a
/// slot at generation [`u64::MAX`] is released, that slot is permanently retired
/// and is never reused.
pub struct HostSlab<T> {
    slots: Vec<Slot<T>>,
    free_head: usize,
    used_bytes: u64,
    limit_bytes: u64,
}

impl<T> HostSlab<T> {
    /// Creates an empty slab with a 1 MiB logical byte quota.
    pub fn new() -> Self {
        Self::with_limit(DEFAULT_LIMIT_BYTES)
    }

    /// Creates an empty slab with the given logical byte quota.
    pub fn with_limit(limit_bytes: u64) -> Self {
        Self {
            slots: Vec::new(),
            free_head: NO_FREE_SLOT,
            used_bytes: 0,
            limit_bytes,
        }
    }

    /// Allocates a slot for `value` and returns its opaque handle.
    pub fn alloc(&mut self, value: T) -> Result<HostHandle<T>, HostSlabError> {
        let charge = slot_bytes::<T>()?;
        let total = checked_quota_total(self.used_bytes, self.limit_bytes, charge)?;

        let mut index = self.free_head;
        while index != NO_FREE_SLOT {
            let (next_free, generation) = {
                let header = &self.slots[index].header;
                debug_assert_eq!(header.state, SlotState::Free);
                (header.next_free, header.generation)
            };

            let Some(next_generation) = generation.checked_add(1) else {
                let header = &mut self.slots[index].header;
                header.state = SlotState::Retired;
                header.next_free = NO_FREE_SLOT;
                self.free_head = next_free;
                index = next_free;
                continue;
            };

            let handle_index = u32::try_from(index).map_err(|_| HostSlabError::HandleOverflow)?;
            self.free_head = next_free;
            let slot = &mut self.slots[index];
            slot.header.generation = next_generation;
            slot.header.state = SlotState::Occupied;
            slot.header.next_free = NO_FREE_SLOT;
            slot.value = Some(value);
            self.used_bytes = total;
            return Ok(HostHandle {
                index: handle_index,
                generation: next_generation,
                marker: PhantomData,
            });
        }

        let index = u32::try_from(self.slots.len()).map_err(|_| HostSlabError::HandleOverflow)?;
        self.slots
            .try_reserve(1)
            .map_err(HostSlabError::Allocation)?;
        self.slots.push(Slot {
            header: SlotHeader {
                generation: 0,
                next_free: NO_FREE_SLOT,
                state: SlotState::Occupied,
            },
            value: Some(value),
        });
        self.used_bytes = total;
        Ok(HostHandle {
            index,
            generation: 0,
            marker: PhantomData,
        })
    }

    /// Returns a shared reference to the value identified by `handle`.
    pub fn get(&self, handle: HostHandle<T>) -> Result<&T, HostSlabError> {
        let index = self.occupied_index(handle)?;
        self.slots[index]
            .value
            .as_ref()
            .ok_or(HostSlabError::StaleHandle)
    }

    /// Returns a mutable reference to the value identified by `handle`.
    ///
    /// The returned borrow prevents calling [`Self::release`] until it is no
    /// longer in use.
    pub fn get_mut(&mut self, handle: HostHandle<T>) -> Result<&mut T, HostSlabError> {
        let index = self.occupied_index(handle)?;
        self.slots[index]
            .value
            .as_mut()
            .ok_or(HostSlabError::StaleHandle)
    }

    /// Releases the value identified by `handle`.
    ///
    /// Releasing an already released, retired, or old-generation handle returns
    /// [`HostSlabError::StaleHandle`] and does not affect the current occupant.
    pub fn release(&mut self, handle: HostHandle<T>) -> Result<(), HostSlabError> {
        let index = self.occupied_index(handle)?;
        let charge = slot_bytes::<T>()?;
        let remaining = self
            .used_bytes
            .checked_sub(charge)
            .ok_or(HostSlabError::SizeOverflow)?;

        let slot = &mut self.slots[index];
        let value = slot.value.take().ok_or(HostSlabError::StaleHandle)?;
        if slot.header.generation == u64::MAX {
            slot.header.state = SlotState::Retired;
            slot.header.next_free = NO_FREE_SLOT;
        } else {
            slot.header.state = SlotState::Free;
            slot.header.next_free = self.free_head;
            self.free_head = index;
        }
        self.used_bytes = remaining;
        drop(value);
        Ok(())
    }

    /// Returns the number of logical bytes currently charged to live slots.
    pub fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    fn occupied_index(&self, handle: HostHandle<T>) -> Result<usize, HostSlabError> {
        let index = usize::try_from(handle.index).map_err(|_| HostSlabError::StaleHandle)?;
        let slot = self.slots.get(index).ok_or(HostSlabError::StaleHandle)?;
        if slot.header.state != SlotState::Occupied || slot.header.generation != handle.generation {
            return Err(HostSlabError::StaleHandle);
        }
        Ok(index)
    }
}

impl<T> Default for HostSlab<T> {
    fn default() -> Self {
        Self::new()
    }
}

fn slot_bytes<T>() -> Result<u64, HostSlabError> {
    let header = u64::try_from(size_of::<SlotHeader>()).map_err(|_| HostSlabError::SizeOverflow)?;
    let value = u64::try_from(size_of::<T>()).map_err(|_| HostSlabError::SizeOverflow)?;
    header.checked_add(value).ok_or(HostSlabError::SizeOverflow)
}

fn checked_quota_total(
    used_bytes: u64,
    limit_bytes: u64,
    charge: u64,
) -> Result<u64, HostSlabError> {
    let total = used_bytes
        .checked_add(charge)
        .ok_or(HostSlabError::SizeOverflow)?;
    if total > limit_bytes {
        return Err(HostSlabError::QuotaExceeded);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn set_generation<T>(slab: &mut HostSlab<T>, handle: &mut HostHandle<T>, generation: u64) {
        let index = usize::try_from(handle.index).unwrap();
        slab.slots[index].header.generation = generation;
        handle.generation = generation;
    }

    fn assert_stale<T>(slab: &mut HostSlab<T>, handle: HostHandle<T>) {
        assert!(matches!(slab.get(handle), Err(HostSlabError::StaleHandle)));
        assert!(matches!(
            slab.get_mut(handle),
            Err(HostSlabError::StaleHandle)
        ));
        assert!(matches!(
            slab.release(handle),
            Err(HostSlabError::StaleHandle)
        ));
    }

    #[test]
    fn default_limit_is_one_mib() {
        let slab = HostSlab::<u8>::default();
        assert_eq!(slab.limit_bytes, 1024 * 1024);
        assert_eq!(slab.used_bytes(), 0);
    }

    #[test]
    fn alloc_get_get_mut_release_and_stale_errors() {
        let charge = slot_bytes::<u8>().unwrap();
        let mut slab = HostSlab::<u8>::with_limit(charge);
        let handle = slab.alloc(7).unwrap();

        assert_eq!(slab.used_bytes(), charge);
        assert_eq!(slab.get(handle).unwrap(), &7);
        *slab.get_mut(handle).unwrap() = 9;
        assert_eq!(slab.get(handle).unwrap(), &9);

        slab.release(handle).unwrap();
        assert_eq!(slab.used_bytes(), 0);
        assert_stale(&mut slab, handle);
    }

    #[test]
    fn reuse_changes_generation_and_preserves_new_occupant() {
        let charge = slot_bytes::<u8>().unwrap();
        let mut slab = HostSlab::<u8>::with_limit(charge);
        let old = slab.alloc(1).unwrap();
        slab.release(old).unwrap();

        let new = slab.alloc(2).unwrap();
        assert_eq!(new.index, old.index);
        assert_ne!(new.generation, old.generation);
        assert!(matches!(slab.get(old), Err(HostSlabError::StaleHandle)));
        assert!(matches!(slab.release(old), Err(HostSlabError::StaleHandle)));
        assert_eq!(slab.get(new).unwrap(), &2);
        assert_eq!(slab.used_bytes(), charge);
    }

    #[test]
    fn quota_boundary_and_failure_are_atomic() {
        let charge = slot_bytes::<u8>().unwrap();
        let mut slab = HostSlab::<u8>::with_limit(charge);
        let handle = slab.alloc(10).unwrap();

        assert!(matches!(slab.alloc(11), Err(HostSlabError::QuotaExceeded)));
        assert_eq!(slab.used_bytes(), charge);
        assert_eq!(slab.get(handle).unwrap(), &10);

        slab.release(handle).unwrap();
        assert_eq!(slab.used_bytes(), 0);

        let mut too_small = HostSlab::<u8>::with_limit(charge - 1);
        assert!(matches!(
            too_small.alloc(1),
            Err(HostSlabError::QuotaExceeded)
        ));
        assert_eq!(too_small.used_bytes(), 0);
    }

    #[test]
    fn zero_sized_values_still_charge_the_header() {
        let header = u64::try_from(size_of::<SlotHeader>()).unwrap();
        assert_eq!(slot_bytes::<()>().unwrap(), header);

        let mut slab = HostSlab::<()>::with_limit(header);
        let handle = slab.alloc(()).unwrap();
        assert_eq!(slab.used_bytes(), header);
        assert!(matches!(slab.alloc(()), Err(HostSlabError::QuotaExceeded)));

        slab.release(handle).unwrap();
        assert_eq!(slab.used_bytes(), 0);
    }

    #[test]
    fn quota_arithmetic_is_checked() {
        assert!(matches!(
            checked_quota_total(u64::MAX, u64::MAX, 1),
            Err(HostSlabError::SizeOverflow)
        ));
        assert!(matches!(
            checked_quota_total(4, 3, 0),
            Err(HostSlabError::QuotaExceeded)
        ));
        assert_eq!(checked_quota_total(4, 4, 0).unwrap(), 4);
    }

    #[test]
    fn generation_exhaustion_permanently_retires_the_slot() {
        let charge = slot_bytes::<u8>().unwrap();
        let mut slab = HostSlab::<u8>::with_limit(charge * 2);
        let mut first = slab.alloc(1).unwrap();
        let first_index = first.index;
        set_generation(&mut slab, &mut first, u64::MAX - 1);
        slab.release(first).unwrap();

        let max_generation = slab.alloc(2).unwrap();
        assert_eq!(max_generation.index, first_index);
        assert_eq!(max_generation.generation, u64::MAX);
        assert!(matches!(slab.get(first), Err(HostSlabError::StaleHandle)));

        slab.release(max_generation).unwrap();
        let retired_index = usize::try_from(first_index).unwrap();
        assert_eq!(slab.slots[retired_index].header.state, SlotState::Retired);
        assert_stale(&mut slab, max_generation);

        let next = slab.alloc(3).unwrap();
        assert_ne!(next.index, first_index);
        assert_eq!(slab.get(next).unwrap(), &3);
        assert!(matches!(
            slab.get(max_generation),
            Err(HostSlabError::StaleHandle)
        ));
    }

    #[test]
    fn release_drops_the_value_exactly_once() {
        struct DropCounter(Rc<Cell<usize>>);

        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let drops = Rc::new(Cell::new(0));
        let mut slab = HostSlab::<DropCounter>::with_limit(slot_bytes::<DropCounter>().unwrap());
        let handle = slab.alloc(DropCounter(Rc::clone(&drops))).unwrap();
        assert_eq!(drops.get(), 0);

        slab.release(handle).unwrap();
        assert_eq!(drops.get(), 1);
        assert!(matches!(
            slab.release(handle),
            Err(HostSlabError::StaleHandle)
        ));
        assert_eq!(drops.get(), 1);
        drop(slab);
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn handles_are_copy_even_for_non_copy_values() {
        let mut slab = HostSlab::<String>::with_limit(slot_bytes::<String>().unwrap());
        let handle = slab.alloc(String::from("host")).unwrap();
        let copied = handle;

        assert_eq!(handle, copied);
        slab.release(copied).unwrap();
        assert!(matches!(slab.get(handle), Err(HostSlabError::StaleHandle)));
    }
}
