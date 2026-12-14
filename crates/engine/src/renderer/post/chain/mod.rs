//! The multi-pass bloom, blur and composite chain.

// Keeps the deprecated legacy overlay wired up until it is removed.
#![allow(deprecated)]

mod passes;
mod process;
mod programs;
mod target;

pub use process::PostProcess;
pub use target::BLOOM_LEVELS;
