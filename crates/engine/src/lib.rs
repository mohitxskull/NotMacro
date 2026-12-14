pub mod anim;
pub mod audio;
pub mod context;
pub mod ecs;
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

pub use runtime::Engine;
