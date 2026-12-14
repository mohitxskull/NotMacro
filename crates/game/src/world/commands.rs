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
//! ```

use std::collections::BTreeMap;

use notmacro_engine::persistence::PersistenceError;

use super::UnitKind;

const TAG_SELECT: u8 = 0;
const TAG_MOVE: u8 = 1;
const TAG_QUEUE: u8 = 2;
const TAG_ATTACK_MOVE: u8 = 3;
const TAG_STOP: u8 = 4;
const TAG_BUILD: u8 = 5;

const KIND_INFANTRY: u8 = 0;
const KIND_TANK: u8 = 1;

/// Stable code for the HQ building in [`PlayerCommand::Build`].
pub const BUILD_HQ: u8 = 0;
/// Stable code for the barracks building in [`PlayerCommand::Build`].
pub const BUILD_BARRACKS: u8 = 1;

/// Default input delay, in ticks, for local commands.
pub const DEFAULT_COMMAND_DELAY: u64 = 2;

/// One deterministic input applied to the game at a tick boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerCommand {
    /// Replace the selection with player units inside the tile rectangle.
    Select { x0: i32, y0: i32, x1: i32, y1: i32 },
    /// Move every selected player unit toward a tile.
    Move { x: i32, y: i32 },
    /// Queue one unit for the player team.
    Queue { kind: UnitKind },
    /// Move selected units toward a tile, engaging enemies encountered.
    AttackMove { x: i32, y: i32 },
    /// Halt selected units where they are.
    Stop,
    /// Place a building for the player team at a tile.
    ///
    /// `kind` is [`BUILD_HQ`] or [`BUILD_BARRACKS`]. The command is ignored when
    /// the player cannot afford it.
    Build { x: i32, y: i32, kind: u8 },
}

impl PlayerCommand {
    /// Encodes this command into its stable binary form.
    pub fn to_bytes(self) -> Vec<u8> {
        match self {
            PlayerCommand::Select { x0, y0, x1, y1 } => {
                let mut out = Vec::with_capacity(1 + 4 * 4);
                out.push(TAG_SELECT);
                for value in [x0, y0, x1, y1] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
                out
            }
            PlayerCommand::Move { x, y } => {
                let mut out = Vec::with_capacity(1 + 2 * 4);
                out.push(TAG_MOVE);
                for value in [x, y] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
                out
            }
            PlayerCommand::Queue { kind } => {
                let code = match kind {
                    UnitKind::Infantry => KIND_INFANTRY,
                    UnitKind::Tank => KIND_TANK,
                };
                vec![TAG_QUEUE, code]
            }
            PlayerCommand::AttackMove { x, y } => {
                let mut out = Vec::with_capacity(1 + 2 * 4);
                out.push(TAG_ATTACK_MOVE);
                for value in [x, y] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
                out
            }
            PlayerCommand::Stop => vec![TAG_STOP],
            PlayerCommand::Build { x, y, kind } => {
                let mut out = Vec::with_capacity(1 + 2 * 4 + 1);
                out.push(TAG_BUILD);
                for value in [x, y] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
                out.push(kind);
                out
            }
        }
    }

    /// Decodes a command previously produced by [`PlayerCommand::to_bytes`].
    ///
    /// Unknown tags, unknown unit kinds and truncated input are reported as
    /// [`PersistenceError::Truncated`]; trailing bytes are rejected.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut cursor = Cursor::new(bytes);
        let command = match cursor.u8()? {
            TAG_SELECT => PlayerCommand::Select {
                x0: cursor.i32()?,
                y0: cursor.i32()?,
                x1: cursor.i32()?,
                y1: cursor.i32()?,
            },
            TAG_MOVE => PlayerCommand::Move {
                x: cursor.i32()?,
                y: cursor.i32()?,
            },
            TAG_QUEUE => PlayerCommand::Queue {
                kind: match cursor.u8()? {
                    KIND_INFANTRY => UnitKind::Infantry,
                    KIND_TANK => UnitKind::Tank,
                    _ => return Err(PersistenceError::Truncated),
                },
            },
            TAG_ATTACK_MOVE => PlayerCommand::AttackMove {
                x: cursor.i32()?,
                y: cursor.i32()?,
            },
            TAG_STOP => PlayerCommand::Stop,
            TAG_BUILD => PlayerCommand::Build {
                x: cursor.i32()?,
                y: cursor.i32()?,
                kind: cursor.u8()?,
            },
            _ => return Err(PersistenceError::Truncated),
        };
        cursor.finish()?;
        Ok(command)
    }
}

/// Input-delay buffer that makes command application lockstep-ready.
///
/// Local input is not applied the instant it happens. It is scheduled for a
/// later tick (`tick + delay`) so every peer in a lockstep session can agree on
/// the tick a command runs on. Commands are stored keyed by
/// `(scheduled tick, submission sequence)`, so draining them is canonical:
/// identical submissions produce identical order on every peer.
#[derive(Clone, Debug)]
pub struct CommandBuffer {
    delay: u64,
    next_sequence: u64,
    scheduled: BTreeMap<(u64, u64), PlayerCommand>,
    ready: Vec<PlayerCommand>,
}

impl CommandBuffer {
    /// Creates a buffer that delays commands by `delay` ticks.
    pub fn new(delay: u64) -> Self {
        Self {
            delay,
            next_sequence: 0,
            scheduled: BTreeMap::new(),
            ready: Vec::new(),
        }
    }

    /// Current input delay, in ticks.
    pub fn delay(&self) -> u64 {
        self.delay
    }

    /// Changes the input delay. Already-scheduled commands keep their tick.
    pub fn set_delay(&mut self, delay: u64) {
        self.delay = delay;
    }

    /// Schedules `command` submitted at `tick` to run at `tick + delay`.
    ///
    /// The submission sequence breaks ties between commands scheduled for the
    /// same tick, preserving the order the player issued them in.
    pub fn push_local(&mut self, tick: u64, command: PlayerCommand) {
        let due = tick.saturating_add(self.delay);
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.scheduled.insert((due, sequence), command);
    }

    /// Returns every command whose scheduled tick has arrived at or before
    /// `tick`, in canonical `(tick, sequence)` order, and removes them.
    ///
    /// Using `<=` (like the replay player) means a skipped tick never loses a
    /// command. Commands scheduled for a later tick are untouched.
    pub fn commands_for_tick(&mut self, tick: u64) -> &[PlayerCommand] {
        self.ready.clear();
        let due: Vec<(u64, u64)> = self
            .scheduled
            .range((0, 0)..=(tick, u64::MAX))
            .map(|(key, _)| *key)
            .collect();
        for key in due {
            if let Some(command) = self.scheduled.remove(&key) {
                self.ready.push(command);
            }
        }
        &self.ready
    }

    /// Whether any command is due at or before `tick`.
    pub fn is_ready(&self, tick: u64) -> bool {
        self.scheduled
            .range((0, 0)..=(tick, u64::MAX))
            .next()
            .is_some()
    }

    /// Number of commands still waiting for their tick.
    pub fn len(&self) -> usize {
        self.scheduled.len()
    }

    /// Whether no command is waiting.
    pub fn is_empty(&self) -> bool {
        self.scheduled.is_empty()
    }

    /// Drops every scheduled command.
    pub fn clear(&mut self) {
        self.scheduled.clear();
        self.ready.clear();
    }
}

/// Bounds-checked little-endian reader for command payloads.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(PersistenceError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PersistenceError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, PersistenceError> {
        let bytes: [u8; 1] = self
            .take(1)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(bytes[0])
    }

    fn i32(&mut self) -> Result<i32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(i32::from_le_bytes(bytes))
    }

    fn finish(self) -> Result<(), PersistenceError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(PersistenceError::TrailingBytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Game, UnitKind};

    fn move_to(x: i32, y: i32) -> PlayerCommand {
        PlayerCommand::Move { x, y }
    }

    #[test]
    fn buffer_delays_by_exactly_n_ticks() {
        let mut buffer = CommandBuffer::new(2);
        buffer.push_local(10, move_to(1, 2));

        assert!(!buffer.is_ready(9));
        assert!(!buffer.is_ready(11));
        assert!(buffer.commands_for_tick(11).is_empty());

        assert!(buffer.is_ready(12));
        assert_eq!(buffer.commands_for_tick(12).to_vec(), vec![move_to(1, 2)]);
        assert!(!buffer.is_ready(12));
        assert!(buffer.is_empty());
    }

    #[test]
    fn same_tick_submissions_stay_in_submission_order() {
        let mut buffer = CommandBuffer::new(1);
        let first = PlayerCommand::Select {
            x0: 1,
            y0: 2,
            x1: 3,
            y1: 4,
        };
        let second = move_to(5, 6);
        let third = PlayerCommand::Stop;

        // Submitted out of tick order: one late command, then two at tick 5.
        buffer.push_local(9, third);
        buffer.push_local(5, first);
        buffer.push_local(5, second);

        assert_eq!(buffer.commands_for_tick(6).to_vec(), vec![first, second]);
        assert_eq!(buffer.commands_for_tick(10).to_vec(), vec![third]);
    }

    #[test]
    fn new_commands_round_trip() {
        for command in [
            PlayerCommand::AttackMove { x: -4, y: 77 },
            PlayerCommand::Stop,
            PlayerCommand::Build {
                x: 12,
                y: 34,
                kind: BUILD_HQ,
            },
            PlayerCommand::Build {
                x: -1,
                y: 0,
                kind: BUILD_BARRACKS,
            },
        ] {
            let bytes = command.to_bytes();
            assert_eq!(PlayerCommand::from_bytes(&bytes), Ok(command));
        }

        // A build command with a truncated payload is rejected.
        let mut truncated = PlayerCommand::Build {
            x: 1,
            y: 2,
            kind: BUILD_HQ,
        }
        .to_bytes();
        truncated.pop();
        assert!(PlayerCommand::from_bytes(&truncated).is_err());
    }

    #[test]
    fn buffered_application_matches_direct_application() {
        let commands = [
            PlayerCommand::Select {
                x0: 80,
                y0: 110,
                x1: 120,
                y1: 146,
            },
            PlayerCommand::Move { x: 128, y: 128 },
            PlayerCommand::Queue {
                kind: UnitKind::Infantry,
            },
        ];

        let mut direct = Game::new(99);
        let mut buffered = Game::new(99);
        buffered.set_command_delay(0);

        for command in commands {
            direct.push_command(command);
            buffered.push_local_command(command);
        }

        direct.tick();
        buffered.tick();

        assert_eq!(direct.checksum(), buffered.checksum());
        assert_eq!(direct.command_log(), buffered.command_log());
    }

    #[test]
    fn buffered_commands_apply_after_the_configured_delay() {
        let mut game = Game::new(5);
        game.set_command_delay(2);
        game.push_local_command(PlayerCommand::Queue {
            kind: UnitKind::Infantry,
        });
        assert_eq!(game.next_command_tick(), 2);

        game.tick(); // tick 1: still buffered
        assert!(game.command_log().is_empty());

        game.tick(); // tick 2: due
        assert_eq!(game.command_log().len(), 1);
        assert_eq!(game.command_log()[0].0, 2);
    }
}
