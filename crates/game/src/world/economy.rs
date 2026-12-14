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
    pub minerals: i32,
}

impl Resources {
    /// Whether this stockpile covers `cost`.
    pub fn can_afford(self, cost: i32) -> bool {
        self.minerals >= cost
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
            let hqs = self.building_count_kind(team as u8, BuildingKind::Hq) as i32;
            if let Some(pool) = self.economy.resources.get_mut(team) {
                pool.minerals += hqs * INCOME_PER_HQ;
            }
        }
    }
}
