use crate::{Error, ErrorKind, Position};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetPool {
    pub soft: u64,
    pub hard: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetDimension {
    Instructions,
    Memory,
    Stack,
    Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetScopeKind {
    Run,
    Function,
    Closure,
    Block,
    Loop,
    MatchArm,
    Temp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetScope {
    pub id: u64,
    pub kind: BudgetScopeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetExhausted {
    pub scope: BudgetScope,
    pub dimension: BudgetDimension,
    /// The amount needed by the next execution step.
    pub requested: u64,
    /// Unreserved budget immediately before the attempted step or abort.
    pub remaining: u64,
    pub limit: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetWarning {
    pub scope: BudgetScope,
    pub dimension: BudgetDimension,
    pub used: u64,
    pub soft: u64,
    pub hard: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub instructions: BudgetPool,
    pub memory: BudgetPool,
    pub stack: BudgetPool,
    pub time: Option<BudgetPool>,
    pub instruction_batch: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunReport {
    pub instructions_executed: u64,
}

/// The run-wide shared memory total for `run_with_budget`.
///
/// The balance is the **currently live** logical bytes charged by every managed
/// pool — arena, runtime strings, RC and own — not a cumulative allocation
/// total. Each charge is released by a matching refund at the resource's real
/// release point (scope exit/unwind, final strong or weak reference, own
/// `take`/drop), so a long loop reusing one scope needs a budget sized for its
/// peak, not for every byte it ever allocated.
///
/// The ledger covers only allocations that already carry a logical byte count.
/// It is not a process RSS limit and does not cover host allocations, allocator
/// capacity, or OS memory pressure.
#[derive(Clone)]
pub(crate) struct MemoryLedger {
    state: Rc<MemoryLedgerState>,
}

/// Which limit governs a memory allocation for one run.
///
/// `run_impl` decides this once. Every allocation site matches on it, so a
/// charge can never consult both authorities (which would hide the structured
/// report behind a per-pool error) or neither (which would silently disable the
/// limit, as happened before this type existed).
#[derive(Clone)]
pub(crate) enum MemoryAuthority {
    /// The legacy wrappers: each pool enforces its own configured quota.
    Pools,
    /// `run_with_budget`: one run-wide ledger is the only authority.
    Shared(MemoryLedger),
}

impl MemoryAuthority {
    pub(crate) fn pools() -> Self {
        Self::Pools
    }

    pub(crate) fn shared(ledger: MemoryLedger) -> Self {
        Self::Shared(ledger)
    }

    pub(crate) fn ledger(&self) -> Option<&MemoryLedger> {
        match self {
            Self::Pools => None,
            Self::Shared(ledger) => Some(ledger),
        }
    }

    /// True when each pool still enforces its own limit.
    pub(crate) fn is_pools(&self) -> bool {
        matches!(self, Self::Pools)
    }
}

struct MemoryLedgerState {
    used: Cell<u64>,
    pool: BudgetPool,
    soft_warned: Cell<bool>,
}

/// A rejected charge against the shared run memory budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryChargeError {
    /// The shared hard limit does not have room for the request.
    Hard {
        used: u64,
        remaining: u64,
        requested: u64,
    },
    /// A soft-warning host callback returned `false`.
    Aborted {
        used: u64,
        remaining: u64,
        requested: u64,
    },
}

impl MemoryLedger {
    pub(crate) fn new(pool: BudgetPool) -> Self {
        Self {
            state: Rc::new(MemoryLedgerState {
                used: Cell::new(0),
                pool,
                soft_warned: Cell::new(false),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn used(&self) -> u64 {
        self.state.used.get()
    }

    /// The configured hard ceiling for this run.
    pub(crate) fn hard(&self) -> u64 {
        self.state.pool.hard
    }

    /// Reserves `bytes` from the shared total.
    ///
    /// The reservation only succeeds while the request fits below the hard
    /// limit; on rejection the ledger is untouched so the caller can report the
    /// failed allocation without leaving a half-committed charge.
    pub(crate) fn try_charge(&self, bytes: u64) -> Result<(), MemoryChargeError> {
        self.would_charge(bytes)?;
        let used = self.state.used.get();
        self.state.used.set(used + bytes);
        Ok(())
    }

    /// Reports whether `bytes` currently fit below the hard limit, leaving the
    /// ledger untouched. Used to preflight a staged allocation.
    pub(crate) fn would_charge(&self, bytes: u64) -> Result<(), MemoryChargeError> {
        let used = self.state.used.get();
        let next = used.checked_add(bytes).ok_or(MemoryChargeError::Hard {
            used,
            remaining: self.remaining(),
            requested: bytes,
        })?;
        if next > self.state.pool.hard {
            return Err(MemoryChargeError::Hard {
                used,
                remaining: self.remaining(),
                requested: bytes,
            });
        }
        Ok(())
    }

    /// Returns the bytes released by the given finalized allocation.
    ///
    /// A caller that got these bytes from a committed allocation can always
    /// refund them. Refunding an amount that was never charged — which can only
    /// happen when a commit aborted midway and left slots with a byte count but
    /// no charge — is reported instead of panicking, mirroring the pool counters
    /// that return an error on the same underflow.
    pub(crate) fn refund(&self, bytes: u64) -> Result<(), MemoryChargeError> {
        let used = self.state.used.get();
        let next = used.checked_sub(bytes).ok_or(MemoryChargeError::Hard {
            used,
            remaining: self.remaining(),
            requested: bytes,
        })?;
        self.state.used.set(next);
        Ok(())
    }

    fn remaining(&self) -> u64 {
        self.state.pool.hard.saturating_sub(self.state.used.get())
    }

    /// Emits the memory soft warning once per run when the shared total crosses
    /// `soft`. Returns `false` when a host callback asked to abort.
    pub(crate) fn check_soft(
        &self,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(), Error> {
        let used = self.state.used.get();
        if self.state.soft_warned.get() || used < self.state.pool.soft {
            return Ok(());
        }
        self.state.soft_warned.set(true);
        if warning(BudgetWarning {
            scope: BudgetScope {
                id: 0,
                kind: BudgetScopeKind::Run,
            },
            dimension: BudgetDimension::Memory,
            used,
            soft: self.state.pool.soft,
            hard: self.state.pool.hard,
        }) {
            return Ok(());
        }
        Err(self.exhausted(
            position,
            MemoryChargeError::Aborted {
                used,
                remaining: self.remaining(),
                requested: 1,
            },
        ))
    }

    pub(crate) fn exhausted(&self, position: Position, error: MemoryChargeError) -> Error {
        let (remaining, requested) = match error {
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
        Error::at(
            ErrorKind::Resource,
            position,
            "shared memory budget exhausted",
        )
        .with_resource_detail(BudgetExhausted {
            scope: BudgetScope {
                id: 0,
                kind: BudgetScopeKind::Run,
            },
            dimension: BudgetDimension::Memory,
            requested,
            remaining,
            limit: self.state.pool.hard,
        })
    }
}

impl Budget {
    pub fn embedded() -> Self {
        Self {
            instructions: BudgetPool {
                soft: 900_000,
                hard: 1_000_000,
            },
            memory: BudgetPool {
                soft: 56 * 1024 * 1024,
                hard: 64 * 1024 * 1024,
            },
            stack: BudgetPool {
                soft: 900_000,
                hard: 1_000_000,
            },
            time: None,
            instruction_batch: 64,
        }
    }

    pub fn cli() -> Self {
        Self {
            instructions: BudgetPool {
                soft: 90_000_000,
                hard: 100_000_000,
            },
            memory: BudgetPool {
                soft: 224 * 1024 * 1024,
                hard: 256 * 1024 * 1024,
            },
            stack: BudgetPool {
                soft: 3_600_000,
                hard: 4_000_000,
            },
            time: None,
            instruction_batch: 4096,
        }
    }

    pub fn batch() -> Self {
        Self {
            instructions: BudgetPool {
                soft: 900_000_000,
                hard: 1_000_000_000,
            },
            memory: BudgetPool {
                soft: 896 * 1024 * 1024,
                hard: 1024 * 1024 * 1024,
            },
            stack: BudgetPool {
                soft: 14_400_000,
                hard: 16_000_000,
            },
            time: None,
            instruction_batch: 4096,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        let valid_pool = |pool: BudgetPool| pool.soft <= pool.hard;
        if self.instruction_batch == 0
            || !valid_pool(self.instructions)
            || !valid_pool(self.memory)
            || !valid_pool(self.stack)
            || self.time.is_some_and(|pool| !valid_pool(pool))
        {
            return Err(Error::at(
                ErrorKind::Resource,
                Position { line: 1, column: 1 },
                "invalid budget configuration",
            ));
        }
        Ok(())
    }
}

pub(crate) struct BudgetState {
    pub(crate) config: Budget,
    pub(crate) instructions_executed: u64,
    remaining: u64,
    batch_remaining: u64,
    batch_start_remaining: u64,
    soft_warned: bool,
    time_started: Instant,
    #[cfg(test)]
    test_elapsed: Duration,
    time_soft_warned: bool,
    legacy: bool,
}

impl BudgetState {
    pub(crate) fn new(config: Budget, legacy: bool) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            instructions_executed: 0,
            remaining: config.instructions.hard,
            batch_remaining: 0,
            batch_start_remaining: config.instructions.hard,
            soft_warned: false,
            time_started: Instant::now(),
            #[cfg(test)]
            test_elapsed: Duration::ZERO,
            time_soft_warned: false,
            legacy,
        })
    }

    pub(crate) fn begin_batch(
        &mut self,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(), Error> {
        if self.batch_remaining != 0 {
            return Ok(());
        }
        if self.remaining == 0 {
            self.batch_start_remaining = 0;
            return Err(self.exhausted(position));
        }
        self.batch_start_remaining = self.remaining;
        let charge = self.config.instruction_batch.min(self.remaining);
        self.remaining -= charge;
        self.batch_remaining = charge;
        let used = self.config.instructions.hard - self.remaining;
        if !self.soft_warned && used >= self.config.instructions.soft {
            self.soft_warned = true;
            if !warning(BudgetWarning {
                scope: BudgetScope {
                    id: 0,
                    kind: BudgetScopeKind::Run,
                },
                dimension: BudgetDimension::Instructions,
                used,
                soft: self.config.instructions.soft,
                hard: self.config.instructions.hard,
            }) {
                return Err(self.exhausted(position));
            }
        }
        Ok(())
    }

    pub(crate) fn check_time(
        &mut self,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(), Error> {
        let Some(pool) = self.config.time else {
            return Ok(());
        };
        let elapsed_duration = self.time_started.elapsed() + {
            #[cfg(test)]
            {
                self.test_elapsed
            }
            #[cfg(not(test))]
            {
                Duration::ZERO
            }
        };
        let elapsed = elapsed_duration.as_millis().min(u128::from(u64::MAX)) as u64;
        if elapsed >= pool.hard {
            return Err(self.time_exhausted(position, pool, elapsed));
        }
        if !self.time_soft_warned && elapsed >= pool.soft {
            self.time_soft_warned = true;
            if !warning(BudgetWarning {
                scope: BudgetScope {
                    id: 0,
                    kind: BudgetScopeKind::Run,
                },
                dimension: BudgetDimension::Time,
                used: elapsed,
                soft: pool.soft,
                hard: pool.hard,
            }) {
                return Err(self.time_exhausted(position, pool, elapsed));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn advance_test_time(&mut self, elapsed: Duration) {
        self.test_elapsed += elapsed;
    }

    pub(crate) fn finish_instruction(&mut self) {
        self.batch_remaining -= 1;
        self.instructions_executed += 1;
    }

    pub(crate) fn report(&self) -> RunReport {
        RunReport {
            instructions_executed: self.instructions_executed,
        }
    }

    fn time_exhausted(&self, position: Position, pool: BudgetPool, elapsed: u64) -> Error {
        let error = Error::at(
            ErrorKind::Resource,
            position,
            if self.legacy {
                "execution time limit exceeded"
            } else {
                "time budget exhausted"
            },
        );
        if self.legacy {
            return error;
        }
        error.with_resource_detail(BudgetExhausted {
            scope: BudgetScope {
                id: 0,
                kind: BudgetScopeKind::Run,
            },
            dimension: BudgetDimension::Time,
            requested: 1,
            remaining: pool.hard.saturating_sub(elapsed),
            limit: pool.hard,
        })
    }

    fn exhausted(&self, position: Position) -> Error {
        let error = Error::at(
            ErrorKind::Resource,
            position,
            if self.legacy {
                "instruction limit exceeded"
            } else {
                "instruction budget exhausted"
            },
        );
        if self.legacy {
            return error;
        }
        error.with_resource_detail(BudgetExhausted {
            scope: BudgetScope {
                id: 0,
                kind: BudgetScopeKind::Run,
            },
            dimension: BudgetDimension::Instructions,
            requested: 1,
            remaining: self.batch_start_remaining,
            limit: self.config.instructions.hard,
        })
    }
}

struct SlotScope {
    id: u64,
    local_slots: usize,
}

pub(crate) struct SlotBudget {
    scopes: Vec<SlotScope>,
    active_locals: usize,
    root_index: usize,
    pool: BudgetPool,
    soft_warned: bool,
}

impl SlotBudget {
    pub(crate) fn new(
        pool: BudgetPool,
        root_local_slots: usize,
        root_kind: BudgetScopeKind,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<Self, Error> {
        let position = Position { line: 1, column: 1 };
        let active_locals = u64::try_from(root_local_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        if active_locals > pool.hard {
            return Err(stack_exhausted(
                position,
                (u64::MAX, root_kind),
                active_locals,
                0,
                pool.hard,
            ));
        }
        let mut budget = Self {
            scopes: vec![SlotScope {
                id: u64::MAX,
                local_slots: root_local_slots,
            }],
            active_locals: root_local_slots,
            root_index: 0,
            pool,
            soft_warned: false,
        };
        budget.warn_if_needed(u64::MAX, root_kind, active_locals, position, warning)?;
        Ok(budget)
    }

    pub(crate) fn enter(
        &mut self,
        id: usize,
        local_slots: usize,
        operand_slots: usize,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(), Error> {
        if self.scopes[self.root_index + 1..]
            .iter()
            .any(|scope| scope.id == id as u64)
        {
            return Err(Error::at(
                ErrorKind::Runtime,
                position,
                "duplicate active scope id",
            ));
        }
        let added = u64::try_from(local_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let operands = u64::try_from(operand_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let active = u64::try_from(self.active_locals).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let active_slots = active
            .checked_add(added)
            .and_then(|slots| slots.checked_add(operands))
            .ok_or_else(|| {
                stack_exhausted(position, self.current_scope(), u64::MAX, 0, self.pool.hard)
            })?;
        if active_slots > self.pool.hard {
            return Err(stack_exhausted(
                position,
                self.current_scope(),
                active_slots,
                self.pool.hard.saturating_sub(active),
                self.pool.hard,
            ));
        }
        self.active_locals += local_slots;
        self.scopes.push(SlotScope {
            id: id as u64,
            local_slots,
        });
        let kind = BudgetScopeKind::Block;
        self.warn_if_needed(id as u64, kind, active_slots, position, warning)
    }

    pub(crate) fn check_operands(
        &mut self,
        operand_slots: usize,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(), Error> {
        let operands = u64::try_from(operand_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let active = u64::try_from(self.active_locals).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let active_slots = active.checked_add(operands).ok_or_else(|| {
            stack_exhausted(position, self.current_scope(), u64::MAX, 0, self.pool.hard)
        })?;
        if active_slots > self.pool.hard {
            return Err(stack_exhausted(
                position,
                self.current_scope(),
                active_slots,
                self.pool.hard.saturating_sub(active),
                self.pool.hard,
            ));
        }
        let (scope_id, kind) = self.current_scope();
        self.warn_if_needed(scope_id, kind, active_slots, position, warning)
    }

    pub(crate) fn exit(&mut self, id: usize, position: Position) -> Result<(), Error> {
        if self.scopes.len() <= self.root_index + 1 {
            return Err(Error::at(
                ErrorKind::Runtime,
                position,
                "exit scope without an active scope",
            ));
        }
        let scope = self.scopes.pop().expect("scope depth was checked");
        if scope.id != id as u64 {
            return Err(Error::at(
                ErrorKind::Runtime,
                position,
                "exit scope id mismatch",
            ));
        }
        self.active_locals -= scope.local_slots;
        Ok(())
    }

    pub(crate) fn unwind_explicit(
        &mut self,
        target_depth: usize,
        position: Position,
    ) -> Result<(), Error> {
        let target = self
            .root_index
            .checked_add(1)
            .and_then(|depth| depth.checked_add(target_depth))
            .ok_or_else(|| {
                Error::at(ErrorKind::Runtime, position, "scope unwind depth overflow")
            })?;
        if target > self.scopes.len() {
            return Err(Error::at(
                ErrorKind::Runtime,
                position,
                "scope unwind target is not an ancestor",
            ));
        }
        self.truncate(target);
        Ok(())
    }

    pub(crate) fn push_frame(
        &mut self,
        local_slots: usize,
        operand_slots: usize,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(usize, usize), Error> {
        let added = u64::try_from(local_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let operands = u64::try_from(operand_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let active = u64::try_from(self.active_locals).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        let active_slots = active
            .checked_add(added)
            .and_then(|slots| slots.checked_add(operands))
            .ok_or_else(|| {
                stack_exhausted(position, self.current_scope(), u64::MAX, 0, self.pool.hard)
            })?;
        if active_slots > self.pool.hard {
            return Err(stack_exhausted(
                position,
                self.current_scope(),
                active_slots,
                self.pool.hard.saturating_sub(active),
                self.pool.hard,
            ));
        }
        let previous_root = self.root_index;
        let depth = self.scopes.len();
        self.active_locals += local_slots;
        self.scopes.push(SlotScope {
            id: u64::MAX,
            local_slots,
        });
        self.root_index = depth;
        self.warn_if_needed(
            u64::MAX,
            BudgetScopeKind::Function,
            active_slots,
            position,
            warning,
        )?;
        Ok((previous_root, depth))
    }

    pub(crate) fn restore_frame(&mut self, root_index: usize, depth: usize) {
        self.truncate(depth);
        self.root_index = root_index;
    }

    fn current_scope(&self) -> (u64, BudgetScopeKind) {
        let scope = &self.scopes[self.scopes.len() - 1];
        if scope.id == u64::MAX {
            (scope.id, BudgetScopeKind::Function)
        } else {
            (scope.id, BudgetScopeKind::Block)
        }
    }

    fn warn_if_needed(
        &mut self,
        id: u64,
        kind: BudgetScopeKind,
        used: u64,
        position: Position,
        warning: &mut dyn FnMut(BudgetWarning) -> bool,
    ) -> Result<(), Error> {
        if !self.soft_warned && used >= self.pool.soft {
            self.soft_warned = true;
            if !warning(BudgetWarning {
                scope: BudgetScope { id, kind },
                dimension: BudgetDimension::Stack,
                used,
                soft: self.pool.soft,
                hard: self.pool.hard,
            }) {
                return Err(stack_exhausted(
                    position,
                    (id, kind),
                    1,
                    self.pool.hard.saturating_sub(used),
                    self.pool.hard,
                ));
            }
        }
        Ok(())
    }

    fn truncate(&mut self, depth: usize) {
        while self.scopes.len() > depth {
            let scope = self.scopes.pop().expect("scope depth was checked");
            self.active_locals -= scope.local_slots;
        }
    }
}

fn stack_exhausted(
    position: Position,
    scope: (u64, BudgetScopeKind),
    requested: u64,
    remaining: u64,
    limit: u64,
) -> Error {
    Error::at(ErrorKind::Resource, position, "stack budget exhausted").with_resource_detail(
        BudgetExhausted {
            scope: BudgetScope {
                id: scope.0,
                kind: scope.1,
            },
            dimension: BudgetDimension::Stack,
            requested,
            remaining,
            limit,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position() -> Position {
        Position { line: 1, column: 1 }
    }

    #[test]
    fn memory_authority_exposes_the_ledger_only_when_shared() {
        // Pools runs expose no ledger, so a legacy run never consults a soft
        // warning it has no meaning for.
        assert!(MemoryAuthority::pools().ledger().is_none());
        assert!(MemoryAuthority::pools().is_pools());

        let ledger = MemoryLedger::new(BudgetPool { soft: 4, hard: 8 });
        let shared = MemoryAuthority::shared(ledger);
        assert!(shared.ledger().is_some());
        assert!(!shared.is_pools());
    }

    #[test]
    fn shared_memory_ledger_charges_and_refunds_atomically() {
        let ledger = MemoryLedger::new(BudgetPool { soft: 4, hard: 8 });
        assert!(ledger.try_charge(4).is_ok());
        assert_eq!(ledger.used(), 4);
        assert!(matches!(
            ledger.try_charge(5),
            Err(MemoryChargeError::Hard {
                remaining: 4,
                requested: 5,
                ..
            })
        ));
        assert_eq!(ledger.used(), 4);
        ledger.refund(4).unwrap();
        assert_eq!(ledger.used(), 0);
    }

    #[test]
    fn shared_memory_ledger_reports_a_refund_it_never_charged() {
        // Refunding more than was charged must be reported, not panic: a commit
        // that aborted midway can leave slots claiming bytes the ledger never
        // took, and the teardown then refunds them.
        let ledger = MemoryLedger::new(BudgetPool { soft: 4, hard: 8 });
        assert!(matches!(
            ledger.refund(1),
            Err(MemoryChargeError::Hard { .. })
        ));
        assert_eq!(ledger.used(), 0);
    }

    #[test]
    fn shared_memory_ledger_soft_warning_fires_once_and_abort_keeps_usage() {
        let ledger = MemoryLedger::new(BudgetPool { soft: 4, hard: 8 });
        ledger.try_charge(4).unwrap();
        let mut warnings = Vec::new();
        ledger
            .check_soft(position(), &mut |warning| {
                warnings.push(warning);
                true
            })
            .unwrap();
        ledger
            .check_soft(position(), &mut |warning| {
                warnings.push(warning);
                true
            })
            .unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].dimension, BudgetDimension::Memory);
        assert_eq!(warnings[0].used, 4);
        let aborting = MemoryLedger::new(BudgetPool { soft: 4, hard: 8 });
        aborting.try_charge(4).unwrap();
        let error = aborting.check_soft(position(), &mut |_| false).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Resource);
        assert_eq!(aborting.used(), 4);
    }

    #[test]
    fn time_soft_warning_is_emitted_once_and_can_continue() {
        let mut config = Budget::embedded();
        config.time = Some(BudgetPool { soft: 5, hard: 10 });
        let mut state = BudgetState::new(config, false).unwrap();
        let mut warnings = Vec::new();
        state.advance_test_time(Duration::from_millis(5));
        state
            .check_time(position(), &mut |warning| {
                warnings.push(warning);
                true
            })
            .unwrap();
        state
            .check_time(position(), &mut |warning| {
                warnings.push(warning);
                true
            })
            .unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].dimension, BudgetDimension::Time);
        assert_eq!(warnings[0].used, 5);
    }

    #[test]
    fn time_soft_warning_callback_can_abort_with_detail() {
        let mut config = Budget::embedded();
        config.time = Some(BudgetPool { soft: 5, hard: 10 });
        let mut state = BudgetState::new(config, false).unwrap();
        state.advance_test_time(Duration::from_millis(6));
        let error = state.check_time(position(), &mut |_| false).unwrap_err();
        let detail = error.resource_detail().unwrap();
        assert_eq!(detail.dimension, BudgetDimension::Time);
        assert_eq!(detail.requested, 1);
        assert_eq!(detail.remaining, 4);
        assert_eq!(detail.limit, 10);
    }

    #[test]
    fn time_hard_limit_stops_before_executing_an_instruction() {
        let mut config = Budget::embedded();
        config.time = Some(BudgetPool { soft: 5, hard: 10 });
        let mut state = BudgetState::new(config, false).unwrap();
        state.advance_test_time(Duration::from_millis(10));
        let error = state.check_time(position(), &mut |_| true).unwrap_err();
        let detail = error.resource_detail().unwrap();
        assert_eq!(detail.dimension, BudgetDimension::Time);
        assert_eq!(detail.remaining, 0);
        assert_eq!(detail.limit, 10);
    }

    #[test]
    fn slot_budget_soft_warning_counts_active_locals_and_operands() {
        let mut budget = SlotBudget::new(
            BudgetPool { soft: 3, hard: 6 },
            2,
            BudgetScopeKind::Run,
            &mut |_| true,
        )
        .unwrap();
        let mut warnings = Vec::new();
        budget
            .check_operands(1, position(), &mut |warning| {
                warnings.push(warning);
                true
            })
            .unwrap();
        budget
            .check_operands(2, position(), &mut |warning| {
                warnings.push(warning);
                true
            })
            .unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].dimension, BudgetDimension::Stack);
        assert_eq!(warnings[0].used, 3);
    }
}
