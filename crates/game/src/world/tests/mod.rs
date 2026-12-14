//! World-level integration tests, grouped by area.

use super::*;

mod checksum;
mod combat;
mod commands;
mod determinism;
mod economy;
mod persist;
mod replay;
mod scratch;

/// Small deterministic xorshift generator (tests must not use a thread RNG).
fn xorshift64(state: &mut u64) -> u64 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    value
}

/// A random but always-valid player command.
fn random_command(rng: &mut u64) -> PlayerCommand {
    let x = (xorshift64(rng) % MAP_W as u64) as i32;
    let y = (xorshift64(rng) % MAP_H as u64) as i32;
    let x2 = (xorshift64(rng) % MAP_W as u64) as i32;
    let y2 = (xorshift64(rng) % MAP_H as u64) as i32;
    match xorshift64(rng) % 6 {
        0 => PlayerCommand::Select {
            x0: x.min(x2),
            y0: y.min(y2),
            x1: x.max(x2),
            y1: y.max(y2),
        },
        1 => PlayerCommand::Move { x, y },
        2 => PlayerCommand::Queue {
            kind: if xorshift64(rng).is_multiple_of(2) {
                UnitKind::Infantry
            } else {
                UnitKind::Tank
            },
        },
        3 => PlayerCommand::AttackMove { x, y },
        4 => PlayerCommand::Stop,
        _ => PlayerCommand::Build {
            x,
            y,
            kind: (xorshift64(rng) % 2) as u8,
        },
    }
}
