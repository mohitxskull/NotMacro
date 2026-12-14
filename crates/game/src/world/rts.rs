//! RTS-specific ECS components.
//!
//! These used to live in `notmacro_engine::ecs`, which leaked genre-specific
//! concepts into the engine. They now belong to the game; the engine ECS keeps
//! only generic primitives (`Position`, `Velocity`, `Health`).
//!
//! All components are plain `Copy` integer data: no floats, no wall clock.

use notmacro_engine::ecs::EntityHandle as Entity;

/// Team identifier. `0` is the human player's team.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Team(pub u8);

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

/// Current unit order. `Attack` stores the target `Entity` handle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Order {
    MoveTo {
        x: i32,
        y: i32,
    },
    Attack {
        entity: Entity,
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
/// `fx`/`fy`; [`notmacro_engine::ecs::Position`] mirrors the rounded tile for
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
    /// Target entity, if still alive. Homing stops when it disappears.
    pub target: Entity,
    /// Fixed-point x coordinate (1/16 tile).
    pub fx: i32,
    /// Fixed-point y coordinate (1/16 tile).
    pub fy: i32,
}
