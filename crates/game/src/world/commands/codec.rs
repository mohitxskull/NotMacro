//! Binary encoding and decoding for [`PlayerCommand`].

use notmacro_engine::persistence::PersistenceError;

use super::{PlayerCommand, UnitKind};

const TAG_SELECT: u8 = 0;
const TAG_MOVE: u8 = 1;
const TAG_QUEUE: u8 = 2;
const TAG_ATTACK_MOVE: u8 = 3;
const TAG_STOP: u8 = 4;
const TAG_BUILD: u8 = 5;

const KIND_INFANTRY: u8 = 0;
const KIND_TANK: u8 = 1;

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
    use super::super::{BUILD_BARRACKS, BUILD_HQ};
    use super::*;
    use crate::world::UnitKind;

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

    fn xorshift64(state: &mut u64) -> u64 {
        let mut value = *state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        *state = value;
        value
    }

    /// Applies a few random byte mutations to `base`.
    fn mutate_bytes(base: &[u8], rng: &mut u64) -> Vec<u8> {
        let mut bytes = base.to_vec();
        for _ in 0..1 + xorshift64(rng) % 4 {
            match xorshift64(rng) % 5 {
                0 if !bytes.is_empty() => {
                    let at = xorshift64(rng) as usize % bytes.len();
                    bytes[at] = xorshift64(rng) as u8;
                }
                1 if !bytes.is_empty() => {
                    let at = xorshift64(rng) as usize % bytes.len();
                    bytes[at] ^= 1 << (xorshift64(rng) % 8);
                }
                2 => {
                    let at = xorshift64(rng) as usize % (bytes.len() + 1);
                    bytes.insert(at, xorshift64(rng) as u8);
                }
                3 if !bytes.is_empty() => {
                    let at = xorshift64(rng) as usize % bytes.len();
                    bytes.remove(at);
                }
                _ => {
                    for _ in 0..xorshift64(rng) % 8 {
                        bytes.push(xorshift64(rng) as u8);
                    }
                }
            }
        }
        bytes
    }

    #[test]
    fn mutated_command_bytes_never_panic_and_decoded_values_reencode() {
        let bases = [
            PlayerCommand::Select {
                x0: -3,
                y0: 4,
                x1: 250,
                y1: -9,
            },
            PlayerCommand::Move { x: 128, y: 64 },
            PlayerCommand::Queue {
                kind: UnitKind::Infantry,
            },
            PlayerCommand::Queue {
                kind: UnitKind::Tank,
            },
            PlayerCommand::AttackMove { x: -7, y: 300 },
            PlayerCommand::Stop,
            PlayerCommand::Build {
                x: 12,
                y: 34,
                kind: BUILD_BARRACKS,
            },
        ];
        let mut rng = 0xA5A5_1234_5678_9ABC;
        for _ in 0..1000 {
            let base = bases[xorshift64(&mut rng) as usize % bases.len()].to_bytes();
            let mutated = mutate_bytes(&base, &mut rng);
            // Must never panic; a successful decode must round-trip.
            if let Ok(command) = PlayerCommand::from_bytes(&mutated) {
                let reencoded = command.to_bytes();
                assert_eq!(PlayerCommand::from_bytes(&reencoded), Ok(command));
            }
        }
    }
}
