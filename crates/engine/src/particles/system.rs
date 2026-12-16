//! The fixed-capacity particle pool, its ring spawner and render path.

use glam::Vec2;

use crate::renderer::{DrawCommand, Renderer};
use crate::rng::{self, system, Rng64};

use super::emitter::Emitter;
use super::particle::{Particle, ParticleShape};

/// Largest frame delta integrated by [`Particles::update`], in seconds.
///
/// A long stall, a resume from sleep or a bogus delta must not teleport every
/// particle across the map or expire them all in one step, so larger deltas are
/// clamped to this value. Non-finite and negative deltas are treated as zero.
pub const MAX_DT: f32 = 0.1;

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
    /// Number of live slots, kept in sync by spawn/update/clear so queries are
    /// O(1) instead of a full scan of the fixed-capacity pool.
    live: usize,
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
            live: 0,
            rng: rng::stream(seed, system::RENDER_VARIANCE, 0, 0),
        }
    }

    /// Number of slots in the pool (fixed for its lifetime).
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Number of live particles.
    pub fn len(&self) -> usize {
        self.live
    }

    /// Whether no particle is currently alive.
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    /// Iterates over live particles.
    pub fn iter(&self) -> impl Iterator<Item = &Particle> {
        self.slots.iter().filter(|p| p.is_alive())
    }

    /// Kills every particle, leaving the capacity and RNG stream intact.
    pub fn clear(&mut self) {
        self.slots.fill(Particle::DEAD);
        self.live = 0;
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
    /// non-finite `dt` spawns nothing, and `dt` is clamped to [`MAX_DT`] exactly
    /// like [`Particles::update`] so a long stall cannot spawn a huge burst.
    /// The spawn count is additionally capped at the pool capacity.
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
        let dt = dt.clamp(0.0, MAX_DT);
        *accumulator += emitter.rate * dt;
        if !accumulator.is_finite() {
            // A pathological rate overflowed the carry: reset instead of
            // poisoning every later call with NaN/infinity.
            *accumulator = 0.0;
            return 0;
        }
        let pending = accumulator.floor().max(0.0);
        // More than the capacity can never be alive at once, so the excess is
        // dropped instead of looping over billions of ring writes. The whole
        // part is consumed either way (only the fraction carries over):
        // subtracting just the spawned count would let a backlog above
        // `u32::MAX` grow forever.
        let capacity = self.slots.len() as f32;
        let spawned = pending.min(capacity) as u32;
        *accumulator -= pending;
        self.spawn_burst(emitter, x, y, spawned);
        spawned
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
        let mut live = self.live;
        for p in &mut self.slots {
            if !p.is_alive() {
                continue;
            }
            p.life = (p.life - dt).max(0.0);
            if !p.is_alive() {
                // This slot was alive when the loop started and just expired.
                live -= 1;
                continue;
            }
            p.vel += p.gravity * dt;
            p.vel *= damping(p.drag);
            p.pos += p.vel * dt;
            p.rotation += p.spin * dt;
        }
        self.live = live;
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
        let was_alive = self.slots[slot].is_alive();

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
        match (was_alive, life > 0.0) {
            (false, true) => self.live += 1,
            (true, false) => self.live -= 1,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_emission_clamps_dt_and_caps_spawns() {
        let mut particles = Particles::new(8, 1);
        let emitter = Emitter {
            rate: 1.0e9,
            ..Emitter::DEFAULT
        };
        let mut accumulator = 0.0;
        // A bogus delta must not loop over billions of spawns.
        let spawned = particles.emit_continuous(&emitter, 0.0, 0.0, 1.0e9, &mut accumulator);
        assert_eq!(spawned, 8);
        assert_eq!(particles.len(), 8);
        assert!(accumulator.is_finite());
        assert!((0.0..1.0).contains(&accumulator));

        // A backlog beyond u32::MAX is dropped, not carried: the carry is
        // only the fraction, so repeated calls cannot grow it forever.
        let mut accumulator = 0.0;
        let huge = Emitter {
            rate: 1.0e12,
            ..Emitter::DEFAULT
        };
        let spawned = particles.emit_continuous(&huge, 0.0, 0.0, 1.0e9, &mut accumulator);
        assert_eq!(spawned, 8);
        assert!(
            (0.0..1.0).contains(&accumulator),
            "the excess must be dropped, got {accumulator}"
        );
        let spawned = particles.emit_continuous(&huge, 0.0, 0.0, 1.0e9, &mut accumulator);
        assert_eq!(spawned, 8);
        assert!((0.0..1.0).contains(&accumulator));
    }

    #[test]
    fn continuous_emission_is_frame_rate_independent() {
        let mut many = Particles::new(64, 2);
        let mut one = Particles::new(64, 2);
        let emitter = Emitter {
            rate: 10.0,
            ..Emitter::DEFAULT
        };
        let (mut acc_many, mut acc_one) = (0.0, 0.0);
        let mut total_many = 0;
        for _ in 0..10 {
            total_many += many.emit_continuous(&emitter, 0.0, 0.0, 0.01, &mut acc_many);
        }
        let total_one = one.emit_continuous(&emitter, 0.0, 0.0, 0.1, &mut acc_one);
        assert_eq!(total_many, total_one);
    }
}
