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

pub mod anim;
pub mod audio;
pub mod context;
pub mod ecs;
pub mod error;
pub mod jobs;
pub mod particles;
pub mod persistence;
pub mod procedural;
pub mod profiler;
pub mod renderer;
pub mod resources;
pub mod rng;
pub mod sim;

mod runtime;

// Facade re-exports: games depend on the engine crate, not on the
// implementation crates it happens to use internally.
pub use glam;
pub use glow;
pub use rand;
pub use rand_chacha;
pub use winit::keyboard::KeyCode;

pub use error::EngineError;
pub use runtime::Engine;

/// The curated, stable engine API a game should use.
///
/// This is the supported contract: everything here is intended for game code,
/// while implementation modules may change shape between releases. It gathers
/// the runtime, renderer, resources, audio, particles, persistence, procedural,
/// animation, profiling, simulation, ECS, job and RNG types a game needs, plus
/// the math/RNG crates types cross the boundary through.
pub mod prelude {
    // Runtime and input.
    pub use crate::context::{Context, InputState};
    pub use crate::error::EngineError;
    pub use crate::Engine;
    pub use crate::KeyCode;

    // Third-party types that cross the engine boundary.
    pub use crate::glam;
    pub use crate::glam::{Mat4, Vec2, Vec3, Vec4};
    pub use crate::glow;
    pub use crate::rand;
    pub use crate::rand_chacha;

    // Rendering.
    pub use crate::renderer::{
        Camera2D, DrawCommand, LightMap, PointLight, PostEffect, PostProcess, PostSettings,
        Renderer,
    };

    // GPU resources.
    pub use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Texture2D};

    // Audio.
    pub use crate::audio::{priority, sfx, Audio, AudioBus};

    // Particles.
    pub use crate::particles::{Emitter, Particle, ParticleShape, Particles, Range, MAX_DT};

    // Persistence.
    pub use crate::persistence::{
        ByteReader, ByteWriter, PersistenceError, Replay, ReplayPlayer, ReplayRecorder, SaveFile,
        Snapshot,
    };

    // Procedural content.
    pub use crate::procedural::{Atlas, AtlasBuilder, GlyphTable, UvRect};

    // Animation.
    pub use crate::anim::{AnimationClip, AnimationSet, Animator};

    // Profiling.
    pub use crate::profiler::{Profiler, Sample, Scope};

    // Deterministic simulation.
    pub use crate::sim::{Cadence, FixedClock, RngState, Simulation, StateHash};

    // ECS primitives.
    pub use crate::ecs::{Ecs, EntityHandle, Health, Position, Velocity};

    // Deterministic parallelism.
    pub use crate::jobs::{
        par_for_each_deterministic, par_map_deterministic, JobGraph, JobGraphError,
    };

    // Keyed random streams.
    pub use crate::rng::{stream, Rng64, SplitMix64};
}
