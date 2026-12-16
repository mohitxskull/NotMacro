//! Primitive, genre-agnostic components.

/// Integer grid position (tile coordinates), never sub-tile floating point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Position {
    /// Horizontal tile coordinate.
    pub x: i32,
    /// Vertical tile coordinate.
    pub y: i32,
}

impl Position {
    /// Creates a tile position.
    pub fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// Squared euclidean distance to `other` in tile units (no floats).
    pub fn distance_squared(self, other: Self) -> i64 {
        let dx = self.x as i64 - other.x as i64;
        let dy = self.y as i64 - other.y as i64;
        dx * dx + dy * dy
    }
}

/// Movement for one tick, in tiles per tick.
///
/// This is the integer step taken last tick. Fixed-point movers may interpret
/// it as 1/16 tile per tick instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Velocity {
    /// Horizontal step in tiles per tick.
    pub dx: i32,
    /// Vertical step in tiles per tick.
    pub dy: i32,
}

/// Hit points. An entity with `current <= 0` is removed by
/// [`Ecs::remove_dead`](super::Ecs::remove_dead).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Health {
    /// Current hit points; `<= 0` means dead.
    pub current: i32,
    /// Maximum hit points.
    pub max: i32,
}

impl Health {
    /// Creates full health with `max` hit points.
    pub fn new(max: i32) -> Self {
        Self { current: max, max }
    }

    /// Whether the entity has no hit points left.
    pub fn is_dead(self) -> bool {
        self.current <= 0
    }
}
