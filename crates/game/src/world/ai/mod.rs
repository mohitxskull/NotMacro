//! Deterministic hierarchical AI opponent for team 1.
//!
//! The AI is a three-level behaviour stack:
//!
//! ```text
//! AiPlan  (strategic intent: Expand / Defend / Attack / Retreat)
//!   └─ AiSub  (task: QueueUnits / Gather / MoveTo)
//!        └─ AiState  (leaf action: Produce / Move / Wait)
//! ```
//!
//! Each level is a frame on [`AiManager::stack`]. When a leaf finishes it is
//! popped and the parent level *resumes*: the sub advances to its next state,
//! or bubbles further up to the next sub, or the plan completes and a new plan
//! is chosen. Decisions are driven only by the tick counter and keyed RNG
//! streams from [`notmacro_engine::prelude::Simulation`]. There is no wall clock, no
//! thread and no floating point anywhere in a decision.
//!
//! Work is staggered with `Cadence`: the whole stack updates once every
//! `AI_DECISION_PERIOD` ticks (phased by team id), so per-tick cost stays
//! constant regardless of how much state the AI carries.

mod hsm;
mod metrics;
mod plan;

#[cfg(test)]
mod tests;

pub use hsm::AiManager;
pub use plan::{AiPlan, AiState, AiSub};

/// Team controlled by the AI.
pub const AI_TEAM: u8 = 1;
