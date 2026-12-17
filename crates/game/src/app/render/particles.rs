//! Particle policy: event-driven emitters and their submission.

use notmacro_engine::prelude::glam::Vec2;
use notmacro_engine::prelude::Renderer;
use notmacro_engine::prelude::{Emitter, ParticleShape, Particles, Range};
use notmacro_game::world::{BuildEvent, GameEvent};

use super::super::TILE;
use super::LAYER_PARTICLE;

// ---------------------------------------------------------------------------
// Particle policy
//
// This is game policy, not engine mechanism. The engine only pools and draws
// particles; these emitters and the two `spawn_*` functions decide what the
// RTS looks like. Replace or delete them freely: nothing here is part of the
// simulation or its checksum.
// ---------------------------------------------------------------------------

/// Converts a tile coordinate to the centre of that tile in world pixels.
fn tile_center(x: f32, y: f32) -> (f32, f32) {
    (x * TILE + TILE * 0.5, y * TILE + TILE * 0.5)
}

/// Infantry muzzle flash: a small, fast, warm spark.
const MUZZLE_FLASH: Emitter = Emitter {
    count: 6,
    speed: Range::new(40.0, 140.0),
    life: Range::new(0.10, 0.28),
    size: Range::new(2.0, 4.0),
    color: [1.0, 0.90, 0.50, 1.0],
    end_color: [1.0, 0.35, 0.05, 0.0],
    gravity: Vec2::new(0.0, 60.0),
    ..Emitter::DEFAULT
};

/// Tank cannon flash: a heavier version of [`MUZZLE_FLASH`].
const CANNON_FLASH: Emitter = Emitter {
    count: 14,
    speed: Range::new(60.0, 220.0),
    life: Range::new(0.15, 0.35),
    size: Range::new(3.0, 6.0),
    color: [1.0, 0.80, 0.35, 1.0],
    end_color: [0.9, 0.20, 0.05, 0.0],
    gravity: Vec2::new(0.0, 80.0),
    ..Emitter::DEFAULT
};

/// Projectile impact / building destruction: an orange fireball.
const EXPLOSION: Emitter = Emitter {
    count: 28,
    speed: Range::new(30.0, 220.0),
    life: Range::new(0.30, 0.80),
    size: Range::new(3.0, 8.0),
    color: [1.0, 0.75, 0.25, 1.0],
    end_color: [0.6, 0.10, 0.05, 0.0],
    gravity: Vec2::new(0.0, 90.0),
    drag: 2.5,
    ..Emitter::DEFAULT
};

/// Unit death: grey debris quads that tumble and fall.
const UNIT_DEBRIS: Emitter = Emitter {
    count: 14,
    speed: Range::new(20.0, 120.0),
    life: Range::new(0.30, 0.70),
    size: Range::new(2.0, 5.0),
    color: [0.80, 0.80, 0.85, 1.0],
    end_color: [0.30, 0.30, 0.35, 0.0],
    gravity: Vec2::new(0.0, 120.0),
    shape: ParticleShape::Quad,
    ..Emitter::DEFAULT
};

/// Selection acknowledgement: a small green blip.
const SELECT_BLIP: Emitter = Emitter {
    count: 8,
    speed: Range::new(10.0, 50.0),
    life: Range::new(0.15, 0.35),
    size: Range::new(1.5, 3.0),
    color: [0.40, 1.0, 0.50, 1.0],
    end_color: [0.20, 0.70, 0.30, 0.0],
    ..Emitter::DEFAULT
};

/// New unit leaves the production queue: a rising team-coloured puff.
const PRODUCTION_PUFF: Emitter = Emitter {
    count: 12,
    speed: Range::new(15.0, 70.0),
    life: Range::new(0.25, 0.55),
    size: Range::new(2.0, 4.5),
    color: [0.55, 0.80, 1.0, 1.0],
    end_color: [0.20, 0.40, 0.75, 0.0],
    gravity: Vec2::new(0.0, -40.0),
    ..Emitter::DEFAULT
};

/// Maps audio-facing [`GameEvent`]s onto particle bursts.
pub(crate) fn spawn_event_particles(particles: &mut Particles, events: &[GameEvent]) {
    for event in events {
        match *event {
            GameEvent::Shoot { x, y, kind } => {
                let (px, py) = tile_center(x, y);
                let emitter = if kind == 0 {
                    &MUZZLE_FLASH
                } else {
                    &CANNON_FLASH
                };
                particles.emit(emitter, px, py);
            }
            GameEvent::Explosion { x, y } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&EXPLOSION, px, py);
            }
            GameEvent::UnitDied { x, y } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&UNIT_DEBRIS, px, py);
            }
            GameEvent::Select { x, y } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&SELECT_BLIP, px, py);
            }
        }
    }
}

/// Maps [`BuildEvent`]s onto particle bursts.
pub(crate) fn spawn_build_particles(particles: &mut Particles, events: &[BuildEvent]) {
    for event in events {
        match *event {
            BuildEvent::UnitProduced { x, y, .. } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&PRODUCTION_PUFF, px, py);
            }
            BuildEvent::BuildingDestroyed { x, y, .. } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&EXPLOSION, px, py);
                particles.emit(&UNIT_DEBRIS, px, py);
            }
            BuildEvent::UnitQueued { .. }
            | BuildEvent::QueueRejected { .. }
            | BuildEvent::ProductionCancelled { .. } => {}
        }
    }
}

/// Submits the particle pool above the world and below the UI.
pub(crate) fn draw_particles(particles: &Particles, renderer: &mut Renderer) {
    particles.submit(renderer, LAYER_PARTICLE);
}
