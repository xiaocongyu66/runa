use crate::{Error, ErrorKind, Position};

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

    pub(crate) fn finish_instruction(&mut self) {
        self.batch_remaining -= 1;
        self.instructions_executed += 1;
    }

    pub(crate) fn report(&self) -> RunReport {
        RunReport {
            instructions_executed: self.instructions_executed,
        }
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
    limit: u64,
}

impl SlotBudget {
    pub(crate) fn new(
        limit: u64,
        root_local_slots: usize,
        _kind: BudgetScopeKind,
    ) -> Result<Self, Error> {
        let position = Position { line: 1, column: 1 };
        let active_locals = u64::try_from(root_local_slots).map_err(|_| {
            Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exceeds host usize",
            )
        })?;
        if active_locals > limit {
            return Err(Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exhausted",
            ));
        }
        Ok(Self {
            scopes: vec![SlotScope {
                id: u64::MAX,
                local_slots: root_local_slots,
            }],
            active_locals: root_local_slots,
            root_index: 0,
            limit,
        })
    }

    pub(crate) fn enter(
        &mut self,
        id: usize,
        local_slots: usize,
        operand_slots: usize,
        position: Position,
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
        if active
            .checked_add(added)
            .and_then(|slots| slots.checked_add(operands))
            .is_none_or(|slots| slots > self.limit)
        {
            return Err(Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exhausted",
            ));
        }
        self.active_locals += local_slots;
        self.scopes.push(SlotScope {
            id: id as u64,
            local_slots,
        });
        Ok(())
    }

    pub(crate) fn check_operands(
        &self,
        operand_slots: usize,
        position: Position,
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
        if active
            .checked_add(operands)
            .is_none_or(|slots| slots > self.limit)
        {
            return Err(Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exhausted",
            ));
        }
        Ok(())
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
        if active
            .checked_add(added)
            .and_then(|slots| slots.checked_add(operands))
            .is_none_or(|slots| slots > self.limit)
        {
            return Err(Error::at(
                ErrorKind::Resource,
                position,
                "stack budget exhausted",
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
        Ok((previous_root, depth))
    }

    pub(crate) fn restore_frame(&mut self, root_index: usize, depth: usize) {
        self.truncate(depth);
        self.root_index = root_index;
    }

    fn truncate(&mut self, depth: usize) {
        while self.scopes.len() > depth {
            let scope = self.scopes.pop().expect("scope depth was checked");
            self.active_locals -= scope.local_slots;
        }
    }
}
