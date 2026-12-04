use std::collections::TryReserveError;

pub(crate) const EXTERNAL_OWNER: u64 = u64::MAX;

#[derive(Debug)]
pub(crate) enum ScopeError {
    InvalidDepth,
    InvalidOwner,
    InvalidSlot,
    Overflow,
    Allocation(TryReserveError),
}

struct ScopeRecord {
    id: u64,
    allocations: Vec<u32>,
}

pub(crate) struct ScopeOwnership {
    scopes: Vec<ScopeRecord>,
    owners: Vec<Option<u64>>,
    positions: Vec<Option<usize>>,
    next_scope_id: u64,
}

impl ScopeOwnership {
    pub(crate) fn new() -> Self {
        let mut ownership = Self {
            scopes: Vec::new(),
            owners: Vec::new(),
            positions: Vec::new(),
            next_scope_id: 0,
        };
        ownership.scopes.push(ScopeRecord {
            id: 0,
            allocations: Vec::new(),
        });
        ownership.next_scope_id = 1;
        ownership
    }

    pub(crate) fn depth(&self) -> usize {
        self.scopes.len()
    }

    pub(crate) fn current_owner(&self) -> u64 {
        self.scopes.last().map_or(0, |scope| scope.id)
    }

    pub(crate) fn push_scope(&mut self) -> Result<u64, ScopeError> {
        let id = self.next_scope_id;
        self.next_scope_id = self
            .next_scope_id
            .checked_add(1)
            .ok_or(ScopeError::Overflow)?;
        self.scopes.try_reserve(1).map_err(ScopeError::Allocation)?;
        self.scopes.push(ScopeRecord {
            id,
            allocations: Vec::new(),
        });
        Ok(id)
    }

    pub(crate) fn resize_slots(&mut self, len: usize) -> Result<(), ScopeError> {
        if len < self.owners.len() {
            return Err(ScopeError::InvalidSlot);
        }
        let additional = len - self.owners.len();
        self.owners
            .try_reserve(additional)
            .map_err(ScopeError::Allocation)?;
        self.positions
            .try_reserve(additional)
            .map_err(ScopeError::Allocation)?;
        self.owners.resize(len, None);
        self.positions.resize(len, None);
        Ok(())
    }

    pub(crate) fn reserve_current(&mut self, count: usize) -> Result<(), ScopeError> {
        self.scopes
            .last_mut()
            .ok_or(ScopeError::InvalidDepth)?
            .allocations
            .try_reserve(count)
            .map_err(ScopeError::Allocation)
    }

    pub(crate) fn record(&mut self, slot: u32) -> Result<(), ScopeError> {
        let slot_index = usize::try_from(slot).map_err(|_| ScopeError::InvalidSlot)?;
        if self.owners.get(slot_index).copied().flatten().is_some() {
            return Err(ScopeError::InvalidSlot);
        }
        let scope = self.scopes.last_mut().ok_or(ScopeError::InvalidDepth)?;
        let position = scope.allocations.len();
        scope
            .allocations
            .try_reserve(1)
            .map_err(ScopeError::Allocation)?;
        scope.allocations.push(slot);
        self.owners[slot_index] = Some(scope.id);
        self.positions[slot_index] = Some(position);
        Ok(())
    }

    pub(crate) fn owner(&self, slot: u32) -> Option<u64> {
        self.owners
            .get(usize::try_from(slot).ok()?)
            .copied()
            .flatten()
    }

    pub(crate) fn transfer(&mut self, slot: u32, target: u64) -> Result<(), ScopeError> {
        let slot_index = usize::try_from(slot).map_err(|_| ScopeError::InvalidSlot)?;
        let Some(owner) = self.owners.get(slot_index).copied().flatten() else {
            return Err(ScopeError::InvalidSlot);
        };
        if owner == target {
            return Ok(());
        }
        if target != EXTERNAL_OWNER && !self.scopes.iter().any(|scope| scope.id == target) {
            return Err(ScopeError::InvalidOwner);
        }
        if target != EXTERNAL_OWNER {
            let target_scope = self
                .scopes
                .iter_mut()
                .find(|scope| scope.id == target)
                .ok_or(ScopeError::InvalidOwner)?;
            target_scope
                .allocations
                .try_reserve(1)
                .map_err(ScopeError::Allocation)?;
        }
        let source_index = self
            .scopes
            .iter()
            .position(|scope| scope.id == owner)
            .ok_or(ScopeError::InvalidOwner)?;
        let source = &mut self.scopes[source_index];
        let position = self.positions[slot_index].ok_or(ScopeError::InvalidSlot)?;
        if source.allocations.get(position).copied() != Some(slot) {
            return Err(ScopeError::InvalidSlot);
        }
        let removed = source.allocations.swap_remove(position);
        debug_assert_eq!(removed, slot);
        if let Some(moved) = source.allocations.get(position).copied() {
            self.positions[usize::try_from(moved).map_err(|_| ScopeError::InvalidSlot)?] =
                Some(position);
        }
        self.positions[slot_index] = None;
        if target == EXTERNAL_OWNER {
            self.owners[slot_index] = Some(EXTERNAL_OWNER);
        } else {
            let target_scope = self
                .scopes
                .iter_mut()
                .find(|scope| scope.id == target)
                .ok_or(ScopeError::InvalidOwner)?;
            let position = target_scope.allocations.len();
            target_scope.allocations.push(slot);
            self.owners[slot_index] = Some(target);
            self.positions[slot_index] = Some(position);
        }
        Ok(())
    }

    pub(crate) fn current_allocations(&self) -> &[u32] {
        self.scopes.last().map_or(&[], |scope| &scope.allocations)
    }

    pub(crate) fn allocation_count_from(&self, depth: usize) -> usize {
        self.scopes
            .iter()
            .skip(depth)
            .map(|scope| scope.allocations.len())
            .sum()
    }

    pub(crate) fn pop_scope(&mut self) -> Result<Vec<u32>, ScopeError> {
        if self.scopes.len() <= 1 {
            return Err(ScopeError::InvalidDepth);
        }
        let scope = self.scopes.pop().ok_or(ScopeError::InvalidDepth)?;
        for slot in &scope.allocations {
            let index = usize::try_from(*slot).map_err(|_| ScopeError::InvalidSlot)?;
            if self.owners.get(index).copied().flatten() != Some(scope.id) {
                return Err(ScopeError::InvalidSlot);
            }
            self.owners[index] = None;
            self.positions[index] = None;
        }
        Ok(scope.allocations)
    }

    pub(crate) fn unwind_to(&mut self, depth: usize) -> Result<Vec<Vec<u32>>, ScopeError> {
        if depth == 0 || depth > self.scopes.len() {
            return Err(ScopeError::InvalidDepth);
        }
        let count = self.scopes.len() - depth;
        let mut batches = Vec::new();
        batches.try_reserve(count).map_err(ScopeError::Allocation)?;
        for _ in 0..count {
            batches.push(self.pop_scope()?);
        }
        Ok(batches)
    }

    pub(crate) fn clear_slot(&mut self, slot: u32) -> Result<(), ScopeError> {
        let index = usize::try_from(slot).map_err(|_| ScopeError::InvalidSlot)?;
        if self.owners.get(index).copied().flatten() != Some(EXTERNAL_OWNER) {
            return Err(ScopeError::InvalidSlot);
        }
        self.owners[index] = None;
        self.positions[index] = None;
        Ok(())
    }
}
