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
    pub fn phase(&self, entity: u64) -> u32 {
        (entity as u32) % self.period.max(1)
    }

    /// Whether `entity` is due on `tick`.
    ///
    /// Deterministic and independent of iteration order. The tick is folded
    /// modulo `2^32`, so it wraps after ~4 billion ticks; that wrap is itself
    /// deterministic and identical on every platform.
    pub fn is_due(&self, tick: u64, entity: u64) -> bool {
        let period = self.period.max(1);
        (tick as u32)
            .wrapping_add(self.phase(entity))
            .wrapping_rem(period)
            == 0
    }
}
