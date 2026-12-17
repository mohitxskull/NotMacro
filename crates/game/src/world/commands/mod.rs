//! Serializable player commands.
//!
//! Every input that changes the simulation is expressed as a [`PlayerCommand`]
//! and pushed into the game instead of mutating it directly. The game applies
//! the queued commands in order at the start of each fixed tick and keeps the
//! applied log for saving and replaying.
//!
//! Encoding is a one-byte tag followed by little-endian fields:
//!
//! ```text
//! Select { x0, y0, x1, y1 }  tag 0  i32 x4
//! Move { x, y }             tag 1  i32 x2
//! Queue { kind }            tag 2  u8 (0 infantry, 1 tank)
//! AttackMove { x, y }       tag 3  i32 x2
//! Stop                      tag 4
//! Build { x, y, kind }      tag 5  i32 x2, u8 (0 HQ, 1 barracks)
//! CancelProduction          tag 6
//! ```

mod buffer;
mod codec;
mod command;

pub use buffer::{CommandBuffer, CommandInbox};
pub use command::{PlayerCommand, BUILD_BARRACKS, BUILD_HQ, DEFAULT_COMMAND_DELAY};
