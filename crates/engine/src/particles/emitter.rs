//! Emitter configuration for spawning particles.

use glam::Vec2;

use super::particle::{ParticleShape, Range};

/// Configuration for spawning particles.
///
/// [`Emitter::DEFAULT`] is a round, fading spark burst; build specialised
/// emitters with struct update syntax:
///
/// ```
/// use notmacro_engine::particles::{Emitter, ParticleShape, Range};
/// let sparks = Emitter {
///     count: 8,
///     speed: Range::new(40.0, 120.0),
///     shape: ParticleShape::Quad,
///     ..Emitter::DEFAULT
/// };
/// # let _ = sparks;
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Emitter {
    /// Particles spawned per [`Particles::emit`](super::Particles::emit) call.
    pub count: u32,
    /// Particles per second for
    /// [`Particles::emit_continuous`](super::Particles::emit_continuous).
    pub rate: f32,
    /// Base direction in radians (0 points along +X).
    pub direction: f32,
    /// Half-angle of the spawn cone in radians. `PI` is a full circle.
    pub spread: f32,
    /// Initial speed range in pixels per second.
    pub speed: Range,
    /// Lifetime range in seconds.
    pub life: Range,
    /// Size range in pixels.
    pub size: Range,
    /// Angular velocity range in radians per second.
    pub spin: Range,
    /// Colour at birth.
    pub color: [f32; 4],
    /// Colour at death (set alpha to 0 for a fade-out).
    pub end_color: [f32; 4],
    /// Constant acceleration applied to every particle.
    pub gravity: Vec2,
    /// Linear drag coefficient.
    pub drag: f32,
    /// Draw shape.
    pub shape: ParticleShape,
}

impl Emitter {
    /// A neutral round spark burst with a soft fade-out.
    pub const DEFAULT: Self = Self {
        count: 1,
        rate: 0.0,
        direction: 0.0,
        spread: std::f32::consts::PI,
        speed: Range::new(10.0, 30.0),
        life: Range::new(0.3, 0.6),
        size: Range::new(2.0, 5.0),
        spin: Range::new(-3.0, 3.0),
        color: [1.0, 1.0, 1.0, 1.0],
        end_color: [1.0, 1.0, 1.0, 0.0],
        gravity: Vec2::ZERO,
        drag: 1.5,
        shape: ParticleShape::Circle,
    };
}

impl Default for Emitter {
    fn default() -> Self {
        Self::DEFAULT
    }
}
