//! Named memory budgets with checked accounting.
//!
//! A [`MemoryBudget`] tracks how many bytes each category has reserved against
//! a per-category limit. Every reservation is checked for both the limit and
//! `usize` overflow, and a failed reservation leaves the budget untouched.

use std::fmt;

/// The categories a [`MemoryBudget`] accounts for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryCategory {
    /// GPU textures and render targets.
    Textures,
    /// Vertex/index/uniform buffers.
    Buffers,
    /// Simulation state and scratch memory.
    Simulation,
    /// Audio voices, buses and sample data.
    Audio,
}

impl MemoryCategory {
    /// Every category, in report order.
    pub const ALL: [Self; 4] = [Self::Textures, Self::Buffers, Self::Simulation, Self::Audio];

    /// Short human-readable name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Textures => "textures",
            Self::Buffers => "buffers",
            Self::Simulation => "simulation",
            Self::Audio => "audio",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Textures => 0,
            Self::Buffers => 1,
            Self::Simulation => 2,
            Self::Audio => 3,
        }
    }
}

/// Why a reservation was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetError {
    /// The reservation would exceed the category limit.
    Exceeded {
        /// Category that rejected the reservation.
        category: MemoryCategory,
        /// Bytes requested.
        requested: usize,
        /// Bytes already reserved.
        used: usize,
        /// Category limit.
        limit: usize,
    },
    /// The reservation would overflow `usize`.
    Overflow {
        /// Category that rejected the reservation.
        category: MemoryCategory,
        /// Bytes requested.
        requested: usize,
        /// Bytes already reserved.
        used: usize,
    },
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exceeded {
                category,
                requested,
                used,
                limit,
            } => write!(
                f,
                "{} budget exceeded: requested {requested} with {used} used of {limit}",
                category.label()
            ),
            Self::Overflow {
                category,
                requested,
                used,
            } => write!(
                f,
                "{} budget overflow: requested {requested} with {used} used",
                category.label()
            ),
        }
    }
}

impl std::error::Error for BudgetError {}

/// One category's usage in a [`MemoryBudget::report`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetReport {
    /// Category.
    pub category: MemoryCategory,
    /// Bytes currently reserved.
    pub used: usize,
    /// Bytes allowed.
    pub limit: usize,
    /// Bytes still available.
    pub remaining: usize,
}

/// Per-category byte accounting against fixed limits.
#[derive(Clone, Debug)]
pub struct MemoryBudget {
    limits: [usize; 4],
    used: [usize; 4],
}

impl MemoryBudget {
    /// A budget with no limits.
    pub fn new() -> Self {
        Self {
            limits: [usize::MAX; 4],
            used: [0; 4],
        }
    }

    /// Set one category's limit.
    pub fn set_limit(&mut self, category: MemoryCategory, limit: usize) {
        self.limits[category.index()] = limit;
    }

    /// Builder form of [`MemoryBudget::set_limit`].
    pub fn with_limit(mut self, category: MemoryCategory, limit: usize) -> Self {
        self.set_limit(category, limit);
        self
    }

    /// Reserve `bytes` in `category`, or reject the whole request.
    pub fn reserve(&mut self, category: MemoryCategory, bytes: usize) -> Result<(), BudgetError> {
        let index = category.index();
        let used = self.used[index];
        let total = used.checked_add(bytes).ok_or(BudgetError::Overflow {
            category,
            requested: bytes,
            used,
        })?;
        let limit = self.limits[index];
        if total > limit {
            return Err(BudgetError::Exceeded {
                category,
                requested: bytes,
                used,
                limit,
            });
        }
        self.used[index] = total;
        Ok(())
    }

    /// Release up to `bytes`, returning how many were actually released.
    pub fn release(&mut self, category: MemoryCategory, bytes: usize) -> usize {
        let index = category.index();
        let released = self.used[index].min(bytes);
        self.used[index] -= released;
        released
    }

    /// Bytes reserved in `category`.
    pub fn used(&self, category: MemoryCategory) -> usize {
        self.used[category.index()]
    }

    /// Limit for `category`.
    pub fn limit(&self, category: MemoryCategory) -> usize {
        self.limits[category.index()]
    }

    /// A snapshot of every category, in [`MemoryCategory::ALL`] order.
    pub fn report(&self) -> Vec<BudgetReport> {
        MemoryCategory::ALL
            .into_iter()
            .map(|category| {
                let index = category.index();
                BudgetReport {
                    category,
                    used: self.used[index],
                    limit: self.limits[index],
                    remaining: self.limits[index].saturating_sub(self.used[index]),
                }
            })
            .collect()
    }
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{BudgetError, MemoryBudget, MemoryCategory};

    #[test]
    fn reserve_enforces_the_limit() {
        let mut budget = MemoryBudget::new().with_limit(MemoryCategory::Textures, 100);
        assert!(budget.reserve(MemoryCategory::Textures, 60).is_ok());
        let error = budget.reserve(MemoryCategory::Textures, 50).unwrap_err();
        assert!(matches!(error, BudgetError::Exceeded { .. }));
        assert_eq!(budget.used(MemoryCategory::Textures), 60, "unchanged");
    }

    #[test]
    fn release_frees_capacity_and_saturates() {
        let mut budget = MemoryBudget::new().with_limit(MemoryCategory::Audio, 100);
        budget.reserve(MemoryCategory::Audio, 80).expect("reserve");
        assert_eq!(budget.release(MemoryCategory::Audio, 30), 30);
        assert_eq!(budget.used(MemoryCategory::Audio), 50);
        assert_eq!(budget.release(MemoryCategory::Audio, 999), 50);
        assert_eq!(budget.used(MemoryCategory::Audio), 0);
        assert!(budget.reserve(MemoryCategory::Audio, 100).is_ok());
    }

    #[test]
    fn accounting_is_overflow_safe() {
        let mut budget = MemoryBudget::new();
        budget
            .reserve(MemoryCategory::Simulation, usize::MAX)
            .expect("reserve max");
        let error = budget.reserve(MemoryCategory::Simulation, 1).unwrap_err();
        assert!(matches!(error, BudgetError::Overflow { .. }));
        assert_eq!(budget.used(MemoryCategory::Simulation), usize::MAX);
    }

    #[test]
    fn report_lists_every_category() {
        let mut budget = MemoryBudget::new().with_limit(MemoryCategory::Buffers, 10);
        budget.reserve(MemoryCategory::Buffers, 4).expect("reserve");
        let report = budget.report();
        assert_eq!(report.len(), MemoryCategory::ALL.len());
        let buffers = report
            .iter()
            .find(|entry| entry.category == MemoryCategory::Buffers)
            .expect("buffers entry");
        assert_eq!(buffers.used, 4);
        assert_eq!(buffers.limit, 10);
        assert_eq!(buffers.remaining, 6);
    }
}
