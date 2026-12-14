//! One pooled particle, its draw shape and the float range emitters sample.

use glam::Vec2;

use crate::rng::Rng64;

/// A float range sampled by emitters, `[min, max]`.
///
/// The bounds are normalised when sampled, so `Range::new(5.0, 1.0)` behaves
/// like `Range::new(1.0, 5.0)`. [`Range::point`] is a constant range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    /// Lower bound (inclusive).
    pub min: f32,
    /// Upper bound (inclusive).
    pub max: f32,
}

impl Range {
    /// A range between `min` and `max`.
    pub const fn new(min: f32, max: f32) -> Self {
        Self { min, max }
    }

    /// A constant range that always samples `value`.
    pub const fn point(value: f32) -> Self {
        Self {
            min: value,
            max: value,
        }
    }

    /// Samples uniformly from the range using `rng`.
    ///
    /// Uses [`Rng64::f32_01`], which is explicitly for cosmetic variance.
    pub fn sample(&self, rng: &mut Rng64) -> f32 {
        let lo = self.min.min(self.max);
        let hi = self.min.max(self.max);
        lo + (hi - lo) * rng.f32_01()
    }
}

/// How a particle is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleShape {
    /// An alpha-masked circle of diameter `size`.
    Circle,
    /// A square quad of side `size`, rotated by the particle's spin.
    Quad,
}

/// One pooled particle. All fields are presentation state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// World position in pixels (Y-down, matching the 2D camera).
    pub pos: Vec2,
    /// Velocity in pixels per second.
    pub vel: Vec2,
    /// Remaining life in seconds; `<= 0` means the slot is dead.
    pub life: f32,
    /// Life the particle spawned with, used for the age fraction.
    pub max_life: f32,
    /// Diameter (circle) or side (quad) in pixels.
    pub size: f32,
    /// Colour at birth.
    pub color: [f32; 4],
    /// Colour at death; the rendered colour is interpolated by age.
    pub end_color: [f32; 4],
    /// Angular velocity in radians per second (only used by quads).
    pub spin: f32,
    /// Current rotation in radians.
    pub rotation: f32,
    /// Constant acceleration in pixels per second squared.
    pub gravity: Vec2,
    /// Linear drag coefficient (velocity decays as `exp(-drag * dt)`).
    pub drag: f32,
    /// Draw shape.
    pub shape: ParticleShape,
}

impl Particle {
    /// An inert slot. `life == 0` so [`Particle::is_alive`] is false.
    pub(super) const DEAD: Self = Self {
        pos: Vec2::ZERO,
        vel: Vec2::ZERO,
        life: 0.0,
        max_life: 1.0,
        size: 0.0,
        color: [0.0; 4],
        end_color: [0.0; 4],
        spin: 0.0,
        rotation: 0.0,
        gravity: Vec2::ZERO,
        drag: 0.0,
        shape: ParticleShape::Circle,
    };

    /// Whether this slot holds a live particle.
    pub fn is_alive(&self) -> bool {
        self.life > 0.0
    }

    /// Age fraction in `0.0..=1.0` (0 at birth, 1 at death).
    pub fn age(&self) -> f32 {
        if self.max_life <= 0.0 {
            1.0
        } else {
            (1.0 - self.life / self.max_life).clamp(0.0, 1.0)
        }
    }

    /// Colour interpolated between [`Particle::color`] and
    /// [`Particle::end_color`] by age.
    pub fn current_color(&self) -> [f32; 4] {
        let t = self.age();
        let mut out = [0.0; 4];
        for (index, channel) in out.iter_mut().enumerate() {
            *channel = self.color[index] + (self.end_color[index] - self.color[index]) * t;
        }
        out
    }
}
