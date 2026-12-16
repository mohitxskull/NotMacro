//! Strategic plan, task and leaf-state hierarchy.

use super::metrics::AiMetrics;

/// Percentage of the per-team army reference at which the AI attacks.
///
/// The reference is derived from the live armies (see
/// [`AiMetrics::army_reference`]), so this threshold follows the shipped slice
/// instead of being a fixed count tuned for an old one.
const AI_ATTACK_PERCENT: i32 = 75;
/// Decision cycles a `Wait` leaf persists before it finishes.
const AI_WAIT_CYCLES: u32 = 4;

/// High-level strategic intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiPlan {
    /// Grow the army and gather near the base.
    Expand,
    /// Enemy is near home: produce and pull units back.
    Defend,
    /// Enough army: push on the player base.
    Attack,
    /// Losing a fight: fall back and regroup.
    Retreat,
}

impl AiPlan {
    /// Every plan in the fixed arbitration order (also the tie-break order).
    pub const ALL: [AiPlan; 4] = [
        AiPlan::Expand,
        AiPlan::Defend,
        AiPlan::Attack,
        AiPlan::Retreat,
    ];

    /// Stable numeric code used for hashing and keyed RNG streams.
    pub fn code(self) -> u8 {
        match self {
            AiPlan::Expand => 0,
            AiPlan::Defend => 1,
            AiPlan::Attack => 2,
            AiPlan::Retreat => 3,
        }
    }

    /// The ordered tasks that make up this plan.
    pub(super) fn subs(self) -> &'static [AiSub] {
        match self {
            AiPlan::Expand => &[AiSub::QueueUnits, AiSub::Gather],
            AiPlan::Defend => &[AiSub::QueueUnits, AiSub::MoveTo],
            AiPlan::Attack => &[AiSub::QueueUnits, AiSub::MoveTo],
            AiPlan::Retreat => &[AiSub::MoveTo, AiSub::QueueUnits],
        }
    }

    /// The sub after `current`, or `None` when the plan is complete.
    pub(super) fn next_sub(self, current: AiSub) -> Option<AiSub> {
        let subs = self.subs();
        let index = subs.iter().position(|sub| *sub == current)?;
        subs.get(index + 1).copied()
    }

    /// Priority score for this plan given the current situation.
    ///
    /// Higher wins. Pure integer math, so it is fully deterministic.
    ///
    /// The bands are ordered so a plan is strictly better than the one it
    /// should preempt: `Retreat` (1,000) > `Defend` (900) > `Attack` (at most
    /// 800) > `Expand` (at most 500). `Defend` therefore always beats `Attack`
    /// while the home base is threatened, instead of tying it and letting the
    /// RNG tie-break flip the plan every cycle.
    pub(super) fn score(self, metrics: &AiMetrics) -> i32 {
        let reference = metrics.army_reference();
        let attack_at = reference * AI_ATTACK_PERCENT / 100;
        match self {
            AiPlan::Retreat => {
                if metrics.enemy_near_home && metrics.army * 3 < metrics.enemy_army {
                    1000
                } else {
                    0
                }
            }
            AiPlan::Defend => {
                if metrics.enemy_near_home {
                    900
                } else {
                    0
                }
            }
            AiPlan::Attack => {
                if metrics.army > 0 && metrics.army >= attack_at {
                    // `reference` is 0 when one side has a single unit and the
                    // other none (endgame): guard the division like Expand.
                    500 + (300 * metrics.army / reference.max(1)).min(300)
                } else {
                    0
                }
            }
            AiPlan::Expand => {
                let attack_at = attack_at.max(1);
                let deficit = (attack_at - metrics.army).clamp(0, attack_at);
                100 + 400 * deficit / attack_at
            }
        }
    }
}

/// Mid-level task inside a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiSub {
    /// Keep the production queue fed.
    QueueUnits,
    /// Move idle units to the home rally point.
    Gather,
    /// Move idle units to the plan's target.
    MoveTo,
}

impl AiSub {
    /// Stable numeric code used for hashing.
    pub fn code(self) -> u8 {
        match self {
            AiSub::QueueUnits => 0,
            AiSub::Gather => 1,
            AiSub::MoveTo => 2,
        }
    }

    /// The ordered leaf states that make up this sub.
    pub(super) fn states(self) -> &'static [AiState] {
        match self {
            AiSub::QueueUnits => &[AiState::Produce, AiState::Wait],
            AiSub::Gather | AiSub::MoveTo => &[AiState::Move, AiState::Wait],
        }
    }

    /// The state after `current`, or `None` when the sub is complete.
    pub(super) fn next_state(self, current: AiState) -> Option<AiState> {
        let states = self.states();
        let index = states.iter().position(|state| *state == current)?;
        states.get(index + 1).copied()
    }
}

/// Leaf action executed on the top of the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiState {
    /// Queue one affordable unit.
    Produce,
    /// Issue move orders toward the plan's target.
    Move,
    /// Idle for a fixed number of decision cycles.
    Wait,
}

impl AiState {
    /// Stable numeric code used for hashing.
    pub fn code(self) -> u8 {
        match self {
            AiState::Produce => 0,
            AiState::Move => 1,
            AiState::Wait => 2,
        }
    }

    /// Decision cycles this leaf stays active when first entered.
    pub(super) fn timer(self) -> u32 {
        match self {
            AiState::Wait => AI_WAIT_CYCLES,
            AiState::Produce | AiState::Move => 0,
        }
    }
}
