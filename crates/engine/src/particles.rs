//! Engine-generic 2D particle system (presentation only).
//!
//! This module knows only about pooled particles, emitter ranges and a render
//! path that submits them through [`crate::renderer::Renderer`]. It has no game
//! concepts: no units, damage or explosions. A game maps its own events onto
//! [`Emitter`]s (see the demo policy in the game crate).
//!
//! # Determinism
//!
//! Particles are **presentation only** and never enter the simulation or its
//! checksum. [`Particles::update`] integrates against a frame delta and may be
//! called with a wall-clock delta; the random source is an [`Rng64`] seeded from
//! a presentation seed supplied by the caller, never the simulation RNG. Given
//! the same seed and the same sequence of calls the pool evolves identically,
//! which is all the determinism the effects need.
//!
//! # Blending
//!
//! Particles are submitted as the renderer's ordinary circles/quads, so they
//! use the renderer's alpha blending (`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`). Additive
//! looking effects are produced with bright, high-alpha colours that fade to a
//! zero alpha over their lifetime (see [`Emitter::end_color`]).
//!
//! # Pooling
//!
//! [`Particles`] pre-allocates a fixed number of slots and never allocates
//! again. Spawning is a ring write: when the pool is full the slot written
//! longest ago is overwritten, so a burst can never grow the pool. There are no
//! globals or `static mut`.

use glam::Vec2;

use crate::renderer::{DrawCommand, Renderer};
use crate::rng::{self, system, Rng64};

/// Largest frame delta integrated by [`Particles::update`], in seconds.
///
/// A long stall, a resume from sleep or a bogus delta must not teleport every
/// particle across the map or expire them all in one step, so larger deltas are
/// clamped to this value. Non-finite and negative deltas are treated as zero.
pub const MAX_DT: f32 = 0.1;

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
    const DEAD: Self = Self {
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
    /// Particles spawned per [`Particles::emit`] call.
    pub count: u32,
    /// Particles per second for [`Particles::emit_continuous`].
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

/// A fixed-capacity pool of presentation particles.
///
/// Construct once with [`Particles::new`], then call [`Particles::update`] each
/// frame, spawn with [`Particles::emit`] / [`Particles::spawn_burst`], and draw
/// with [`Particles::submit`]. The pool never allocates after construction.
pub struct Particles {
    /// The fixed slot array. `slots.len()` is the capacity.
    slots: Vec<Particle>,
    /// Ring cursor: the slot the next spawn overwrites.
    cursor: usize,
    /// Presentation-only random source.
    rng: Rng64,
}

impl Particles {
    /// Creates a pool of `capacity` slots seeded from a presentation seed.
    ///
    /// `capacity` is clamped to at least one. The seed only affects cosmetic
    /// variance; it must not be the simulation seed.
    pub fn new(capacity: usize, seed: u64) -> Self {
        let capacity = capacity.max(1);
        Self {
            slots: vec![Particle::DEAD; capacity],
            cursor: 0,
            rng: rng::stream(seed, system::RENDER_VARIANCE, 0, 0),
        }
    }

    /// Number of slots in the pool (fixed for its lifetime).
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Number of live particles.
    pub fn len(&self) -> usize {
        self.slots.iter().filter(|p| p.is_alive()).count()
    }

    /// Whether no particle is currently alive.
    pub fn is_empty(&self) -> bool {
        !self.slots.iter().any(Particle::is_alive)
    }

    /// Iterates over live particles.
    pub fn iter(&self) -> impl Iterator<Item = &Particle> {
        self.slots.iter().filter(|p| p.is_alive())
    }

    /// Kills every particle, leaving the capacity and RNG stream intact.
    pub fn clear(&mut self) {
        self.slots.fill(Particle::DEAD);
    }

    /// Spawns `count` particles from `emitter` at `(x, y)`, recycling slots as
    /// needed. The pool never grows: after `count > capacity` spawns only the
    /// last `capacity` writes are alive.
    pub fn spawn_burst(&mut self, emitter: &Emitter, x: f32, y: f32, count: u32) {
        for _ in 0..count {
            self.spawn_one(emitter, x, y);
        }
    }

    /// Spawns [`Emitter::count`] particles at `(x, y)`.
    pub fn emit(&mut self, emitter: &Emitter, x: f32, y: f32) {
        self.spawn_burst(emitter, x, y, emitter.count);
    }

    /// Spawns particles according to [`Emitter::rate`], carrying the fractional
    /// remainder in `accumulator` so emission is frame-rate independent.
    ///
    /// Returns the number of particles spawned this call. A non-positive or
    /// non-finite `dt` spawns nothing.
    pub fn emit_continuous(
        &mut self,
        emitter: &Emitter,
        x: f32,
        y: f32,
        dt: f32,
        accumulator: &mut f32,
    ) -> u32 {
        if !dt.is_finite() || dt <= 0.0 || emitter.rate <= 0.0 {
            return 0;
        }
        *accumulator += emitter.rate * dt;
        let count = accumulator.floor().max(0.0) as u32;
        *accumulator -= count as f32;
        self.spawn_burst(emitter, x, y, count);
        count
    }

    /// Integrates all live particles by `dt` seconds.
    ///
    /// `dt` is clamped to `[0, MAX_DT]`; non-finite values are treated as zero.
    /// Dead slots are skipped, so the cost is one branch per slot.
    pub fn update(&mut self, dt: f32) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_DT)
        } else {
            0.0
        };
        if dt == 0.0 {
            return;
        }
        let damping = |drag: f32| (-drag.max(0.0) * dt).exp();
        for p in &mut self.slots {
            if !p.is_alive() {
                continue;
            }
            p.life = (p.life - dt).max(0.0);
            if !p.is_alive() {
                continue;
            }
            p.vel += p.gravity * dt;
            p.vel *= damping(p.drag);
            p.pos += p.vel * dt;
            p.rotation += p.spin * dt;
        }
    }

    /// Submits every live particle as a draw command on `layer`.
    ///
    /// Circles go through [`DrawCommand::Circle`]; quads through
    /// [`DrawCommand::Rect`] so their spin is visible. Both reuse the
    /// renderer's white texture, so no extra GPU resource is needed.
    pub fn submit(&self, renderer: &mut Renderer, layer: i32) {
        for p in self.iter() {
            let color = p.current_color();
            match p.shape {
                ParticleShape::Circle => renderer.submit(DrawCommand::Circle {
                    x: p.pos.x,
                    y: p.pos.y,
                    radius: p.size * 0.5,
                    color,
                    layer,
                }),
                ParticleShape::Quad => renderer.submit(DrawCommand::Rect {
                    x: p.pos.x,
                    y: p.pos.y,
                    w: p.size,
                    h: p.size,
                    rotation: p.rotation,
                    color,
                    layer,
                }),
            }
        }
    }

    /// Writes one particle into the ring slot and advances the cursor.
    fn spawn_one(&mut self, emitter: &Emitter, x: f32, y: f32) {
        if self.slots.is_empty() {
            return;
        }
        let slot = self.cursor;
        self.cursor = (self.cursor + 1) % self.slots.len();

        let angle = emitter.direction + (self.rng.f32_01() * 2.0 - 1.0) * emitter.spread;
        let speed = emitter.speed.sample(&mut self.rng);
        let life = emitter.life.sample(&mut self.rng).max(0.0);
        let size = emitter.size.sample(&mut self.rng).max(0.0);
        let spin = emitter.spin.sample(&mut self.rng);
        let (sin, cos) = angle.sin_cos();

        self.slots[slot] = Particle {
            pos: Vec2::new(x, y),
            vel: Vec2::new(cos * speed, sin * speed),
            life,
            max_life: life,
            size,
            color: emitter.color,
            end_color: emitter.end_color,
            spin,
            rotation: self.rng.f32_01() * std::f32::consts::TAU,
            gravity: emitter.gravity,
            drag: emitter.drag,
            shape: emitter.shape,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emitter() -> Emitter {
        Emitter {
            count: 3,
            speed: Range::point(50.0),
            life: Range::point(0.5),
            size: Range::point(4.0),
            spin: Range::point(1.0),
            spread: 0.0,
            ..Emitter::DEFAULT
        }
    }

    #[test]
    fn pool_caps_and_recycles() {
        let mut particles = Particles::new(4, 7);
        assert_eq!(particles.capacity(), 4);
        assert!(particles.is_empty());

        // Far more particles than slots: the ring recycles, it never grows.
        particles.spawn_burst(&emitter(), 10.0, 20.0, 10);
        assert_eq!(particles.capacity(), 4);
        assert_eq!(particles.len(), 4);

        // More spawns stay capped.
        particles.spawn_burst(&emitter(), 0.0, 0.0, 9);
        assert_eq!(particles.capacity(), 4);
        assert_eq!(particles.len(), 4);

        // Once everything expires the slots are free again.
        particles.update(MAX_DT);
        for _ in 0..20 {
            particles.update(MAX_DT);
        }
        assert!(particles.is_empty());
        particles.spawn_burst(&emitter(), 1.0, 1.0, 2);
        assert_eq!(particles.len(), 2);
    }

    #[test]
    fn lifetime_expires_particles() {
        let mut particles = Particles::new(8, 1);
        let short = Emitter {
            life: Range::point(0.5),
            ..emitter()
        };
        particles.spawn_burst(&short, 0.0, 0.0, 3);
        assert_eq!(particles.len(), 3);

        particles.update(0.05);
        assert_eq!(particles.len(), 3, "not expired yet");

        // `update` clamps long deltas, so advance in bounded steps until the
        // 0.5 s lifetime is spent.
        let mut steps = 0;
        while !particles.is_empty() && steps < 100 {
            particles.update(MAX_DT);
            steps += 1;
        }
        assert!(particles.is_empty(), "lifetime eventually expires");
    }

    #[test]
    fn burst_spawns_exactly_n() {
        let mut particles = Particles::new(64, 3);
        particles.spawn_burst(&emitter(), 5.0, 6.0, 5);
        assert_eq!(particles.len(), 5);

        particles.emit(&emitter(), 0.0, 0.0);
        assert_eq!(particles.len(), 8, "emit uses emitter.count");
    }

    #[test]
    fn deterministic_given_a_seeded_rng() {
        let mut a = Particles::new(16, 42);
        let mut b = Particles::new(16, 42);
        a.spawn_burst(&emitter(), 1.0, 2.0, 6);
        b.spawn_burst(&emitter(), 1.0, 2.0, 6);
        let a_particles: Vec<Particle> = a.iter().copied().collect();
        let b_particles: Vec<Particle> = b.iter().copied().collect();
        assert_eq!(a_particles, b_particles);

        // A different presentation seed diverges.
        let mut c = Particles::new(16, 43);
        c.spawn_burst(&emitter(), 1.0, 2.0, 6);
        let c_particles: Vec<Particle> = c.iter().copied().collect();
        assert_ne!(a_particles, c_particles);
    }

    #[test]
    fn update_clamps_delta() {
        let mut particles = Particles::new(4, 9);
        particles.spawn_burst(&emitter(), 0.0, 0.0, 1);
        let before = particles.iter().next().copied().unwrap();

        // Non-finite and negative deltas are ignored.
        particles.update(f32::NAN);
        particles.update(-1.0);
        let after_ignored = particles.iter().next().copied().unwrap();
        assert_eq!(before.life, after_ignored.life);

        // A huge delta only advances by MAX_DT.
        particles.update(1000.0);
        let after_huge = particles.iter().next().copied().unwrap();
        let expected = before.life - MAX_DT;
        assert!((after_huge.life - expected).abs() < 1e-5);
    }

    #[test]
    fn continuous_emission_carries_the_remainder() {
        let mut particles = Particles::new(32, 5);
        let mut accumulator = 0.0;
        let stream = Emitter {
            rate: 10.0,
            ..emitter()
        };
        // 10/s over 0.05 s is half a particle: nothing yet.
        assert_eq!(
            particles.emit_continuous(&stream, 0.0, 0.0, 0.05, &mut accumulator),
            0
        );
        // Another half completes one particle.
        assert_eq!(
            particles.emit_continuous(&stream, 0.0, 0.0, 0.05, &mut accumulator),
            1
        );
        assert_eq!(particles.len(), 1);
        assert!(accumulator.abs() < 1e-6);
    }

    #[test]
    fn age_and_colour_interpolate() {
        let mut particles = Particles::new(1, 11);
        let emitter = Emitter {
            // Half of MAX_DT's lifetime, so one clamped step is exactly mid-life.
            life: Range::point(MAX_DT * 2.0),
            color: [1.0, 0.0, 0.0, 1.0],
            end_color: [0.0, 0.0, 1.0, 0.0],
            ..emitter()
        };
        particles.spawn_burst(&emitter, 0.0, 0.0, 1);
        let birth = particles.iter().next().copied().unwrap();
        assert!(birth.age() <= 1e-6);
        assert_eq!(birth.current_color(), [1.0, 0.0, 0.0, 1.0]);

        particles.update(MAX_DT);
        let mid = particles.iter().next().copied().unwrap();
        let color = mid.current_color();
        assert!((color[0] - 0.5).abs() < 1e-5);
        assert!((color[2] - 0.5).abs() < 1e-5);
    }
}
