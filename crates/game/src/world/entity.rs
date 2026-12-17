//! RTS-specific ECS components.
//!
//! The engine ECS provides only generic primitives (`Position`, `Velocity`,
//! `Health`); the genre-specific components in this module belong to the game.
//!
//! All components are plain `Copy` integer data: no floats, no wall clock.
//!
//! # Orders vs. combat state
//!
//! [`Order`] is durable player intent and [`CombatTarget`] is transient combat
//! state. Combat never rewrites an order; it only fills or clears the target.
//! Movement reads both, following the engagement policy below.
//!
//! | intent         | acquires (radius)              | chases                                | fires in range | moves                     |
//! |----------------|--------------------------------|---------------------------------------|----------------|---------------------------|
//! | `Idle`         | sight, capped by chase cap     | yes, defensively, inside the cap      | yes            | only to chase             |
//! | `MoveTo`       | firing range                   | never                                 | yes            | always to the destination |
//! | `AttackMoveTo` | sight, capped by chase cap     | while out of range and inside the cap | yes            | target while chasing, else destination |
//! | `Hold`         | sight (never chases, no cap)    | never                                 | yes            | never                     |
//!
//! The chase cap is twice the unit's firing range: a target farther than that
//! is dropped even if it is still visible. Chasing intents therefore acquire at
//! most at the cap (`min(perception, cap)`), so a target they would drop
//! immediately is never acquired. `Hold` never chases, so it searches the full
//! sight radius and may briefly hold a target that is out of the chase cap.

use notmacro_engine::prelude::Position;

use super::StableId;

/// Team identifier. `0` is the human player's team.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Team(pub u8);

impl Team {
    /// Dense index into per-team tables, or `None` for an unknown team.
    ///
    /// Every `[_; TEAM_COUNT]` indexing must go through this (or an explicit
    /// range check): a corrupt save or network byte must never index out of
    /// bounds.
    #[inline]
    pub fn index(self) -> Option<usize> {
        let index = self.0 as usize;
        (index < super::TEAM_COUNT).then_some(index)
    }

    /// Validates a raw team byte, returning it on error.
    ///
    /// Used at deserialisation boundaries (saves, commands) so an invalid team
    /// becomes a decode error instead of a live [`Team`].
    #[inline]
    pub fn try_new(value: u8) -> Result<Self, u8> {
        let team = Self(value);
        match team.index() {
            Some(_) => Ok(team),
            None => Err(value),
        }
    }
}

/// The two unit types in the vertical slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UnitKind {
    #[default]
    Infantry,
    Tank,
}

/// Selection flag, set by the selection system for player-team units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Selected(pub bool);

/// Durable player intent for a unit.
///
/// This never stores a combat target: see [`CombatTarget`] for that. The
/// engagement policy of each intent is documented on the module.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Order {
    /// Travel to `(x, y)` without diverting for combat (it may still shoot at
    /// something already in range). Arrival returns the unit to [`Order::Idle`].
    MoveTo { x: i32, y: i32 },
    /// Travel to `(x, y)`, engaging enemies on the way and resuming the
    /// destination when the target dies, escapes or leaves the chase cap.
    AttackMoveTo { x: i32, y: i32 },
    /// Stationary defence: acquire and shoot in range, never chase, until
    /// another order arrives.
    Hold,
    /// No standing intent: may chase a target defensively, otherwise stays.
    #[default]
    Idle,
}

impl Order {
    /// Whether this intent is a travel order, with its destination.
    pub fn travel_target(self) -> Option<(i32, i32)> {
        match self {
            Order::MoveTo { x, y } | Order::AttackMoveTo { x, y } => Some((x, y)),
            Order::Hold | Order::Idle => None,
        }
    }
}

/// Consecutive blocked step attempts after which movement retries the slot.
///
/// This counts *step attempts* (one per due movement step), not simulation
/// ticks: a unit steps only every few ticks. See [`MoveGoal::blocked`].
pub const MOVE_GOAL_REASSIGN_ATTEMPTS: u16 = 24;

/// Reserved travel slot for one unit inside a group's destination region.
///
/// A group travel order ([`Order::MoveTo`] or [`Order::AttackMoveTo`]) keeps
/// one shared destination, so every unit follows the same flow field. Near the
/// destination each unit steers to its own distinct slot instead of piling onto
/// the centre tile (which used to leave all but the first arrival waiting
/// forever).
///
/// * `slot: None` - no reserved slot: no free tile was left, or the unit was
///   ordered outside a group (the AI issues plain `MoveTo`). The unit travels
///   to the order destination itself.
/// * `slot: Some(position)` - the unit's own tile in the region; arrival is
///   reaching it exactly.
/// * `blocked` - consecutive step attempts that could not move. At
///   [`MOVE_GOAL_REASSIGN_ATTEMPTS`] movement tries once to reassign the slot
///   to another free tile in the region; a unit that still cannot move keeps
///   the growing counter, which is the record that it is waiting rather than
///   lost (and no further scan happens until a step succeeds and resets it).
///   A successful step resets it.
///
/// Cleared on arrival, on [`Order::Hold`] and on [`Order::Idle`]; every new
/// travel order replaces it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MoveGoal {
    /// The unit's own destination tile, if one was reserved.
    pub slot: Option<Position>,
    /// Blocked step attempts since the last successful step.
    pub blocked: u16,
}

/// Current combat target of a unit, if any.
///
/// This is the only place transient combat state lives. It is cleared when
/// the target dies, disappears, or exceeds the chase cap; combat writes it,
/// never [`Order`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CombatTarget(pub Option<StableId>);

/// Ticks remaining before the entity may attack again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AttackCooldown(pub u32);

/// Marker/data for a projectile entity.
///
/// Projectile coordinates are stored as fixed-point 1/16 tile units in
/// `fx`/`fy`; [`notmacro_engine::prelude::Position`] mirrors the rounded tile for
/// rendering and queries. `velocity.dx`/`velocity.dy` are also in 1/16 tile
/// units per tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Projectile {
    /// Damage dealt on impact.
    pub damage: i32,
    /// The firing team (the projectile never damages its own team).
    pub team: Team,
    /// Remaining lifetime in ticks; zero means "remove me".
    pub ttl: u32,
    /// Target entity identity, if still alive. Homing stops when it disappears.
    pub target: StableId,
    /// Fixed-point x coordinate (1/16 tile).
    pub fx: i32,
    /// Fixed-point y coordinate (1/16 tile).
    pub fy: i32,
}
