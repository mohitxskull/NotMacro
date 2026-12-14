//! NotMacro engine facade.
//!
//! # Contract: mechanism, not policy
//!
//! The engine provides **mechanism**: rendering, audio synthesis, the
//! simulation clock, ECS primitives, persistence codecs, procedural content
//! primitives, deterministic job scheduling and profiling. It deliberately
//! ships no content, rules or balance, and it knows nothing about a particular
//! genre.
//!
//! The game provides **policy**: content, rules, which lights and particles to
//! spawn, and the UI. Games should depend on [`prelude`] (the curated, stable
//! surface) rather than reaching into implementation modules. Modules remain
//! public for engine-internal composition and for tools, but [`prelude`] is the
//! supported contract.
//!
//! # Test layout
//!
//! Unit tests live inline in the file that owns the code they test. Tests that
//! drive a whole module tree through its public surface (a full `Game`, a
//! renderer chain, a save container) live in that module's `tests.rs` or
//! `tests/` directory. A test belongs to exactly one of the two, never both.

pub mod anim;
pub mod audio;
pub mod context;
pub mod ecs;
pub mod error;
pub mod jobs;
pub mod mem;
pub mod particles;
pub mod persistence;
pub mod procedural;
pub mod profiler;
pub mod renderer;
pub mod resources;
pub mod rng;
pub mod sim;

mod runtime;

#[cfg(test)]
mod test_support;

/// The curated, stable engine API a game should use.
///
/// This is the supported contract: everything here is intended for game code,
/// while implementation modules may change shape between releases. It gathers
/// the runtime, renderer, resources, audio, particles, persistence, procedural,
/// animation, profiling, simulation, ECS, job and RNG types a game needs, plus
/// the math/RNG crates types cross the boundary through.
///
/// This is also the only import root for those types: the crate root does not
/// re-export them a second time.
pub mod prelude {
    // Runtime and input.
    pub use crate::context::{Context, InputState};
    pub use crate::error::EngineError;
    pub use crate::runtime::Engine;
    pub use winit::keyboard::KeyCode;

    // Third-party types that cross the engine boundary.
    pub use glam;
    pub use glam::{Mat4, Vec2, Vec3, Vec4};
    pub use glow;
    pub use rand;
    pub use rand_chacha;

    // Rendering.
    pub use crate::renderer::{
        Camera2D, DrawCommand, LightMap, PointLight, PostProcess, PostSettings, Renderer,
    };

    // GPU resources.
    pub use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Teardown, Texture2D};

    // Audio.
    pub use crate::audio::{priority, sfx, Audio, AudioBus};

    // Particles.
    pub use crate::particles::{Emitter, Particle, ParticleShape, Particles, Range, MAX_DT};

    // Persistence.
    pub use crate::persistence::{
        ByteReader, ByteWriter, PersistenceError, Replay, ReplayPlayer, ReplayRecorder, SaveFile,
        Schema, Section, SectionedReader, SectionedSave, Snapshot,
    };

    // Procedural content.
    pub use crate::procedural::{
        add_font, blit, filled_circle, filled_rect, glyph_image, glyph_table, put, thick_line,
        Atlas, AtlasBuilder, GlyphTable, RgbaImage, UvRect, FONT, GLYPH_H, GLYPH_W,
    };

    // Animation.
    pub use crate::anim::{AnimationClip, AnimationSet, Animator};

    // Profiling.
    pub use crate::profiler::{Profiler, Sample, Scope};

    // Memory management and allocation observability.
    pub use crate::mem::{
        counters, report, scope, AllocCounters, AllocReport, AllocScope, Arena, BudgetError,
        BudgetReport, MemoryBudget, MemoryCategory, ScopeReport, TrackingAllocator, TransientArena,
        TypedArena,
    };

    // Deterministic simulation.
    pub use crate::sim::{Cadence, FixedClock, RngState, Simulation, StateHash};

    // ECS primitives.
    pub use crate::ecs::{
        Changes, CommandQueue, Ecs, EntityHandle, Health, OrderedQuery, Position, Velocity,
    };

    // Deterministic parallelism.
    pub use crate::jobs::{
        par_for_each_deterministic, par_map_deterministic, JobGraph, JobGraphError, JobPool,
    };

    // Keyed random streams and the named system ids.
    pub use crate::rng::{stream, system, Rng64, SplitMix64};
}
