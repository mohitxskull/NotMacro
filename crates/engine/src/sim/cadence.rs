//! Staggered per-entity work cadence.

/// A staggered work cadence for spreading many entities across ticks.
///
/// Running every entity every tick makes per-tick cost grow linearly with the
/// entity count. Instead, give entity `e` a phase `e % period` and only run it
/// on ticks where `(tick + phase) % period == 0`. Every entity then runs
/// exactly once per `period` ticks, but each tick only handles roughly
/// `entity_count / period` of them, so per-tick cost stays constant as the
/// world grows. AI decisions, economy updates and pathfinding are typical
/// users.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cadence {
    /// Number of ticks in one full cycle. Zero is treated as one.
    pub period: u32,
}

impl Cadence {
    /// Creates a cadence with the given period (clamped to at least 1).
    pub fn new(period: u32) -> Self {
        Self {
            period: period.max(1),
        }
    }

    /// The tick offset assigned to `entity`, in `0..period`.
    ///
    /// The full 64-bit entity value is used (`entity % period`); nothing is
    /// truncated to 32 bits, so entities that differ only above bit 31 still
    /// get different phases.
    pub fn phase(&self, entity: u64) -> u32 {
        (entity % u64::from(self.period.max(1))) as u32
    }

    /// Whether `entity` is due on `tick`.
    ///
    /// Deterministic and independent of iteration order. Both the tick and the
    /// phase are reduced in `u64`, so there is no `2^32` wrap: the schedule is
    /// exact for the whole `u64` tick range and identical on every platform.
    pub fn is_due(&self, tick: u64, entity: u64) -> bool {
        let period = u64::from(self.period.max(1));
        (tick % period + u64::from(self.phase(entity))).is_multiple_of(period)
    }
}
