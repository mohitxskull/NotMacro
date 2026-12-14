//! Checkpoint fuzz: save/restore must be indistinguishable from not restoring.
//!
//! Covers metric 7 ("restore arbitrary simulation checkpoints"). For random
//! seeds, random pre-histories and random command streams it checks:
//!
//! 1. save -> restore reproduces the exact checksum and tick,
//! 2. save -> tick k1 -> restore -> tick k2 matches the uninterrupted run.
//!
//! Ignored by default because each restore rebuilds the path graph and fog.
//!
//! ```text
//! cargo test -p notmacro-game --test checkpoint_fuzz -- --ignored --nocapture
//! $env:NOTMACRO_FUZZ_CASES = "32"
//! ```

use notmacro_engine::prelude::Snapshot;
use notmacro_game::world::{Game, PlayerCommand, UnitKind};

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// Small deterministic xorshift generator (no thread RNG in tests).
fn next_u64(state: &mut u64) -> u64 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    value
}

fn random_command(rng: &mut u64) -> PlayerCommand {
    let x = (next_u64(rng) % 256) as i32;
    let y = (next_u64(rng) % 256) as i32;
    match next_u64(rng) % 6 {
        0 => PlayerCommand::Select {
            x0: x,
            y0: y,
            x1: x + 20,
            y1: y + 20,
        },
        1 => PlayerCommand::Move { x, y },
        2 => PlayerCommand::Queue {
            kind: if next_u64(rng).is_multiple_of(2) {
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
            kind: (next_u64(rng) % 2) as u8,
        },
    }
}

#[test]
#[ignore = "checkpoint fuzz; run with --ignored (see the module docs)"]
fn save_tick_restore_matches_the_uninterrupted_run() {
    let cases = env_u64("NOTMACRO_FUZZ_CASES", 8);
    let mut rng = env_u64("NOTMACRO_FUZZ_SEED", 0x0DDB_A115_EED1_2345).max(1);

    for case in 0..cases {
        let seed = next_u64(&mut rng);

        // Random pre-history, with commands interleaved.
        let mut game = Game::new(seed);
        let pre = 1 + next_u64(&mut rng) % 80;
        for _ in 0..pre {
            if next_u64(&mut rng).is_multiple_of(4) {
                game.push_command(random_command(&mut rng));
            }
            game.tick();
        }

        // (1) save -> restore reproduces the state exactly.
        let mut checkpoint = Vec::new();
        game.snapshot(&mut checkpoint);
        let expected = game.checksum();
        let expected_tick = game.sim().tick;

        let mut restored = Game::new(seed ^ 0xFFFF_FFFF);
        restored.restore(&checkpoint).expect("valid checkpoint");
        assert_eq!(restored.sim().tick, expected_tick, "case {case}: tick");
        assert_eq!(restored.checksum(), expected, "case {case}: restore");

        // (2) split the continuation: k1 ticks, checkpoint again, k2 ticks.
        let k1 = 1 + next_u64(&mut rng) % 20;
        let k2 = 1 + next_u64(&mut rng) % 20;
        for _ in 0..k1 {
            if next_u64(&mut rng).is_multiple_of(4) {
                let command = random_command(&mut rng);
                game.push_command(command);
                restored.push_command(command);
            }
            game.tick();
            restored.tick();
        }
        assert_eq!(
            restored.checksum(),
            game.checksum(),
            "case {case}: divergence after {k1} ticks"
        );

        let mut mid = Vec::new();
        restored.snapshot(&mut mid);
        let mut resumed = Game::new(seed ^ 0xAAAA_AAAA);
        resumed.restore(&mid).expect("valid mid checkpoint");
        for _ in 0..k2 {
            if next_u64(&mut rng).is_multiple_of(4) {
                let command = random_command(&mut rng);
                game.push_command(command);
                resumed.push_command(command);
            }
            game.tick();
            resumed.tick();
        }
        assert_eq!(
            resumed.checksum(),
            game.checksum(),
            "case {case}: save->tick->restore->tick diverged from the uninterrupted run"
        );

        eprintln!(
            "fuzz case {case}: seed {seed:#x}, pre {pre}, split {k1}+{k2}, checksum {:#018x}",
            game.checksum()
        );
    }

    eprintln!("checkpoint fuzz passed: {cases} cases");
}
