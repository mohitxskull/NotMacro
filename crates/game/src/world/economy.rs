//! Team resources and the deterministic income trickle.
//!
//! Income rule (the single rule used by the game): every 30 ticks each living
//! HQ adds 5 minerals to its team. There is no wall clock and no randomness in
//! income, so accrual is a pure function of the tick counter and HQ count.

use super::buildings::BuildingKind;
use super::Game;

/// Number of teams tracked by the economy (team 0 is the player).
pub const TEAM_COUNT: usize = 2;
/// Minerals every team starts with.
pub const STARTING_MINERALS: i32 = 120;

/// Ticks between income payouts.
const INCOME_PERIOD: u64 = 30;
/// Minerals each living HQ pays out per period.
const INCOME_PER_HQ: i32 = 5;

/// One team's stockpile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resources {
    minerals: i32,
}

impl Resources {
    /// Creates a stockpile holding `minerals`.
    pub const fn new(minerals: i32) -> Self {
        Self { minerals }
    }

    /// Minerals currently held.
    pub const fn minerals(self) -> i32 {
        self.minerals
    }

    /// Whether this stockpile covers `cost`.
    pub fn can_afford(self, cost: i32) -> bool {
        self.minerals >= cost
    }

    /// Adds income (or any positive adjustment), saturating at `i32::MAX`.
    ///
    /// Saturating instead of `+=`: the stockpile is persisted, and a restored
    /// value near the maximum must not overflow (panic in debug, wrap into a
    /// negative balance in release) on the next income tick.
    pub fn add(&mut self, amount: i32) {
        self.minerals = self.minerals.saturating_add(amount);
    }

    /// Deducts a cost. Callers check [`Resources::can_afford`] first.
    pub fn spend(&mut self, cost: i32) {
        self.minerals -= cost;
    }

    /// Overwrites the stockpile, e.g. when restoring a save.
    pub fn set(&mut self, minerals: i32) {
        self.minerals = minerals;
    }
}

impl Game {
    /// Current resources of `team` (zero for an unknown team).
    pub fn resources(&self, team: u8) -> Resources {
        self.economy
            .resources
            .get(team as usize)
            .copied()
            .unwrap_or_default()
    }

    /// Adds HQ income on period boundaries.
    pub(super) fn economy_system(&mut self) {
        if !self.sim.tick.is_multiple_of(INCOME_PERIOD) {
            return;
        }
        for team in 0..TEAM_COUNT {
            let hqs = self.building_count_kind(team as u8, BuildingKind::Hq);
            if let Some(pool) = self.economy.resources.get_mut(team) {
                pool.add(hq_income(hqs));
            }
        }
    }
}

/// Minerals one income period pays for `hqs` headquarters.
///
/// The count comes from the ECS as a `usize`. Converting and multiplying with
/// saturating arithmetic means an extreme (or corrupt) world can only cap the
/// payout at `i32::MAX`; it can never wrap into a negative income.
fn hq_income(hqs: usize) -> i32 {
    let hqs = i32::try_from(hqs).unwrap_or(i32::MAX);
    hqs.saturating_mul(INCOME_PER_HQ)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_saturates_instead_of_overflowing() {
        let mut pool = Resources::new(i32::MAX - 2);
        pool.add(5);
        assert_eq!(pool.minerals(), i32::MAX);

        pool.add(i32::MAX);
        assert_eq!(pool.minerals(), i32::MAX);

        let mut small = Resources::new(10);
        small.add(5);
        assert_eq!(small.minerals(), 15);
    }

    #[test]
    fn hq_income_saturates_instead_of_wrapping() {
        assert_eq!(hq_income(0), 0);
        assert_eq!(hq_income(3), 3 * INCOME_PER_HQ);
        assert_eq!(hq_income(usize::MAX), i32::MAX);
        assert_eq!(
            hq_income((i32::MAX as usize / INCOME_PER_HQ as usize) + 1),
            i32::MAX
        );
    }
}
