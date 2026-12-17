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
//! # Features
//!
//! The platform stacks are opt-in: `window` (winit/glutin runtime), `render`
//! (batched 2D renderer and particles), `audio` (cpal synth) and `image`
//! (in-memory RGBA buffers for procedural content). The `sim`, `ecs`, `jobs`,
//! `mem`, `persistence` and `rng` modules are always available, so a headless
//! simulation can build with `--no-default-features`.
//!
//! # Test layout
//!
//! Unit tests live inline in the file that owns the code they test. Tests that
//! drive a whole module tree through its public surface (a full `Game`, a
//! renderer chain, a save container) live in that module's `tests.rs` or
//! `tests/` directory. A test belongs to exactly one of the two, never both.

#[cfg(feature = "image")]
pub mod anim;
#[cfg(feature = "audio")]
pub mod audio;
#[cfg(feature = "window")]
/// Per-window state, the input snapshot and the thread-bound GL capability.
pub mod context;
pub mod ecs;
pub mod error;
pub mod forensics;
pub mod jobs;
pub mod lockstep;
pub mod mem;
pub mod net;
#[cfg(feature = "render")]
pub mod particles;
pub mod persistence;
#[cfg(feature = "image")]
pub mod procedural;
pub mod profiler;
#[cfg(feature = "render")]
pub mod renderer;
pub mod resources;
pub mod rng;
pub mod sim;
pub mod spatial;

#[cfg(feature = "window")]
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
/// The prelude is **closed**: every type named by a prelude item is itself
/// reachable from the prelude (see the `prelude_closure` test), and the
/// third-party crates whose types appear in public signatures are re-exported
/// here.
///
/// This is also the only import root for those types: the crate root does not
/// re-export them a second time.
pub mod prelude {
    // Runtime and input.
    #[cfg(feature = "window")]
    pub use crate::context::{Context, InputState};
    pub use crate::error::EngineError;
    #[cfg(feature = "window")]
    pub use crate::runtime::{
        Engine, EngineConfig, EngineEvent, EngineHandler, FrameContext, Modifiers, MouseButton,
    };
    #[cfg(feature = "window")]
    pub use glutin;
    #[cfg(feature = "window")]
    pub use raw_window_handle;
    #[cfg(feature = "window")]
    pub use winit;
    #[cfg(feature = "window")]
    pub use winit::keyboard::KeyCode;

    // Third-party types that cross the engine boundary.
    pub use glam;
    pub use glam::{Mat4, Vec2, Vec3, Vec4};
    pub use glow;
    pub use hecs;
    #[cfg(feature = "image")]
    pub use image;
    pub use rand;
    pub use rand_chacha;

    // Rendering.
    #[cfg(feature = "render")]
    pub use crate::renderer::{
        Camera2D, DrawCommand, LightMap, PointLight, PostProcess, PostSettings, Renderer,
        TextureArray,
    };

    // GPU resources.
    pub use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Teardown, Texture2D};

    // Audio.
    #[cfg(feature = "audio")]
    pub use crate::audio::{priority, sfx, Audio, AudioBus};

    // Particles.
    #[cfg(feature = "render")]
    pub use crate::particles::{Emitter, Particle, ParticleShape, Particles, Range, MAX_DT};

    // Persistence.
    pub use crate::persistence::{
        crc32, write_atomic, ByteReader, ByteWriter, PersistenceError, PersistenceIoError, Replay,
        ReplayPlayer, ReplayRecorder, SaveFile, Schema, Section, SectionedReader, SectionedSave,
        Snapshot, REPLAY_FORMAT_VERSION, SAVE_FORMAT_VERSION, SECTIONED_VERSION,
    };

    // Procedural content.
    #[cfg(feature = "image")]
    pub use crate::procedural::{
        add_font, blit, filled_circle, filled_rect, glyph_image, glyph_table, put, thick_line,
        Atlas, AtlasBuilder, GlyphTable, RgbaImage, UvRect, FONT, GLYPH_H, GLYPH_W,
    };

    // Animation.
    #[cfg(feature = "image")]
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

    // Spatial broadphase.
    pub use crate::spatial::{CellRect, Grid, SpatialIndex};

    // ECS primitives.
    pub use crate::ecs::{
        Changes, CommandQueue, Ecs, EntityHandle, Health, OrderedQuery, Position, Velocity,
    };

    // Deterministic parallelism.
    pub use crate::jobs::{
        par_for_each_deterministic, par_map_deterministic, JobGraph, JobGraphError, JobPool,
    };

    // Lockstep/rollback sessions.
    pub use crate::lockstep::{
        pump, FrameInputs, InputBuffer, LockstepError, LockstepResult, MemoryTransport, Message,
        PlayerId, RollbackSession, SessionConfig, SessionState, StateRing, SyncTestSession,
        Transport,
    };

    // TCP transport for lockstep sessions (std::net, no extra dependency).
    pub use crate::net::TcpTransport;

    // Keyed random streams and the named system ids.
    pub use crate::rng::{stream, system, Rng64, SplitMix64};
}

#[cfg(test)]
mod prelude_closure {
    //! Compile-time check that the prelude names every third-party type it
    //! exposes through other prelude items.

    #![allow(unused_imports)]

    use super::prelude::*;

    fn assert_nameable<T>() {}

    #[test]
    fn third_party_types_in_public_signatures_are_reachable() {
        assert_nameable::<hecs::Entity>();
        assert_nameable::<glow::Context>();
        assert_nameable::<glam::Vec2>();
        assert_nameable::<rand::rngs::StdRng>();
        assert_nameable::<rand_chacha::ChaCha20Rng>();

        #[cfg(feature = "image")]
        assert_nameable::<image::RgbaImage>();
        #[cfg(feature = "image")]
        assert_nameable::<RgbaImage>();

        #[cfg(feature = "window")]
        assert_nameable::<winit::window::Window>();
        #[cfg(feature = "window")]
        assert_nameable::<winit::keyboard::KeyCode>();
        #[cfg(feature = "window")]
        assert_nameable::<raw_window_handle::HandleError>();
        #[cfg(feature = "window")]
        assert_nameable::<glutin::error::Error>();
        #[cfg(feature = "window")]
        assert_nameable::<EngineConfig>();

        #[cfg(feature = "render")]
        assert_nameable::<TextureArray>();
    }
}
