//! RTS-specific ECS components.
//!
//! The engine ECS provides only generic primitives (`Position`, `Velocity`,
//! `Health`); the genre-specific components in this module belong to the game.
//!
//! All components are plain `Copy` integer data: no floats, no wall clock.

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

/// Current unit order. `Attack` stores the target's [`StableId`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Order {
    MoveTo {
        x: i32,
        y: i32,
    },
    Attack {
        entity: StableId,
    },
    #[default]
    Idle,
}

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
