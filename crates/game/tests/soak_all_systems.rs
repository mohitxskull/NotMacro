//! Full game-on-top soak: every RTS subsystem driven headlessly for 20k ticks.
//!
//! The run exercises AI, combat/projectiles, fog, economy, production,
//! pathfinding/flow fields, buffered commands, a mid-run save/restore round
//! trip, checksum sampling and replay record+verify. Invariants checked:
//!
//! 1. no panic, tick strictly advances;
//! 2. entity/projectile counts stay sane and buildings remain;
//! 3. a snapshot restored into a fresh game reproduces the checksum, then stays
//!    checksum-identical to the original for a continuation window;
//! 4. live heap bytes do not grow without bound after warm-up;
//! 5. the recorded replay re-applies the command log and every sampled
//!    checksum verifies.
//!
//! Configure with `NOTMACRO_SOAK_ALL_TICKS` (default 20000),
//! `NOTMACRO_SOAK_ALL_SEED` and `NOTMACRO_SOAK_ALL_CHECKPOINT`. The test is
//! ignored by default because a debug build takes minutes; run it with:
//!
//! ```text
//! cargo test -p notmacro-game --test soak_all_systems --release -- --ignored --nocapture
//! ```

use std::alloc::System;

use notmacro_engine::prelude::{
    counters, ReplayPlayer, ReplayRecorder, Snapshot, TrackingAllocator,
};
use notmacro_game::world::{Game, GameOutcome, PlayerCommand, UnitKind};

#[global_allocator]
static ALLOCATOR: TrackingAllocator<System> = TrackingAllocator::new(System);

/// One checksum sample every this many ticks (mirrors the app's replay policy).
const CHECKSUM_INTERVAL: u64 = 180;
/// Ticks the restored game is advanced in lockstep with the original.
const CONTINUATION_TICKS: u64 = 500;
/// Upper bound on live-byte growth after the warm-up baseline.
const MAX_LIVE_GROWTH: usize = 64 * 1024 * 1024;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// A deterministic command script that keeps every subsystem busy.
fn command_for_tick(tick: u64) -> Option<PlayerCommand> {
    let cycle = tick / 600;
    let phase = tick % 600;
    let x = 20 + ((cycle * 37) % 200) as i32;
    let y = 20 + ((cycle * 53) % 200) as i32;
    match phase {
        // Grab the whole army, then make it move and fight.
        1 => Some(PlayerCommand::Select {
            x0: 0,
            y0: 0,
            x1: 255,
            y1: 255,
        }),
        60 => Some(PlayerCommand::Move { x, y }),
        150 => Some(PlayerCommand::AttackMove {
            x: 255 - x,
            y: 255 - y,
        }),
        // Economy / production: some succeed, some are rejected.
        300 => Some(PlayerCommand::Queue {
            kind: if cycle.is_multiple_of(2) {
                UnitKind::Infantry
            } else {
                UnitKind::Tank
            },
        }),
        400 => Some(PlayerCommand::Build {
            x: 90 + (cycle % 40) as i32,
            y: 90 + (cycle % 30) as i32,
            kind: (cycle % 2) as u8,
        }),
        500 => Some(PlayerCommand::Stop),
        _ => None,
    }
}

#[test]
#[ignore = "long-running soak; run with --ignored (release recommended)"]
fn all_systems_soak() {
    let ticks = env_u64("NOTMACRO_SOAK_ALL_TICKS", 20_000);
    let seed = env_u64("NOTMACRO_SOAK_ALL_SEED", 0xC0FF_EE12_3456_789A);
    let checkpoint_at = env_u64("NOTMACRO_SOAK_ALL_CHECKPOINT", ticks / 2).min(ticks);
    // Let the working set reach steady state before comparing live bytes.
    let baseline_at = (ticks / 4).max(1);

    let mut game = Game::new(seed);
    let mut recorder = ReplayRecorder::new(seed);
    let mut recorded_commands = 0usize;
    let mut snapshot = Vec::new();
    let mut gameplay_events = 0usize;
    let mut build_events = 0usize;
    let mut checkpoint_done = false;
    let mut baseline: Option<usize> = None;
    let mut peak_live = 0usize;
    let mut last_tick = 0;

    while game.sim().tick < ticks {
        if let Some(command) = command_for_tick(game.sim().tick + 1) {
            recorder.record_command(game.next_command_tick(), command.to_bytes());
            recorded_commands += 1;
            game.push_local_command(command);
        }

        game.tick();
        let tick = game.sim().tick;
        assert_eq!(tick, last_tick + 1, "tick must advance exactly once");
        last_tick = tick;

        // Drain exactly like the app frame so event queues stay bounded.
        gameplay_events += game.drain_events().len();
        build_events += game.drain_build_events().len();

        // The whole-state checksum includes the pending-command inbox. A
        // replay schedules commands just in time, so it can only reproduce
        // that state at ticks where the inbox is empty; sample only those.
        if tick.is_multiple_of(CHECKSUM_INTERVAL) && game.pending_commands().next().is_none() {
            recorder.record_checksum(tick, game.checksum());
        }

        if tick.is_multiple_of(1_000) {
            assert!(game.unit_count() > 0, "army vanished at tick {tick}");
            assert!(
                game.unit_count() <= 10_000,
                "unit count grew unboundedly at tick {tick}: {}",
                game.unit_count()
            );
            assert!(
                game.projectile_count() <= 10_000,
                "projectile count grew unboundedly at tick {tick}: {}",
                game.projectile_count()
            );
            // A decided match can raze every building afterwards (surviving
            // units keep fighting), but an ongoing one cannot: the outcome is
            // derived from the HQ counts. This used to hold unconditionally
            // only because attack orders on buildings were never chased.
            assert!(
                game.building_count(0) + game.building_count(1) >= 1
                    || game.outcome() != GameOutcome::Ongoing,
                "every building disappeared while the game is still ongoing at tick {tick}"
            );
        }

        // Memory growth: sample after the working set has warmed up.
        if tick == baseline_at {
            baseline = Some(counters().live_bytes);
        }
        if baseline.is_some() {
            peak_live = peak_live.max(counters().live_bytes);
        }

        if !checkpoint_done && tick >= checkpoint_at {
            checkpoint_done = true;
            snapshot.clear();
            game.snapshot(&mut snapshot);
            let expected = game.checksum();

            let mut restored = Game::new(seed ^ 0xFFFF_FFFF);
            restored
                .restore(&snapshot)
                .expect("checkpoint must restore");
            assert_eq!(restored.sim().tick, tick, "restore tick");
            assert_eq!(restored.checksum(), expected, "checksum after restore");

            // Advance both in lockstep with identical commands: the restored
            // game must stay indistinguishable from the uninterrupted one.
            for step in 0..CONTINUATION_TICKS {
                if let Some(command) = command_for_tick(game.sim().tick + 1) {
                    recorder.record_command(game.next_command_tick(), command.to_bytes());
                    recorded_commands += 1;
                    game.push_local_command(command);
                    restored.push_local_command(command);
                }
                game.tick();
                restored.tick();
                if (step + 1).is_multiple_of(25) {
                    assert_eq!(
                        restored.checksum(),
                        game.checksum(),
                        "restored game diverged at tick {}",
                        game.sim().tick
                    );
                }
            }
            assert_eq!(
                restored.unit_count(),
                game.unit_count(),
                "units after restore"
            );
            assert_eq!(
                restored.projectile_count(),
                game.projectile_count(),
                "projectiles after restore"
            );
            gameplay_events += game.drain_events().len();
            build_events += game.drain_build_events().len();
            // The continuation advanced the original game; resync the
            // monotonic-tick assertion with it.
            last_tick = game.sim().tick;
        }
    }

    assert!(checkpoint_done, "the checkpoint window never ran");
    assert!(gameplay_events > 0, "the soak produced no gameplay events");
    assert!(build_events > 0, "the soak produced no build events");

    let base = baseline.expect("memory baseline was sampled");
    assert!(
        peak_live.saturating_sub(base) < MAX_LIVE_GROWTH,
        "live heap grew by {} bytes after warm-up",
        peak_live.saturating_sub(base)
    );

    // --- Replay: re-apply the recorded command log and verify every sample --
    let replay = recorder.finish();
    let sampled = replay.checksums().to_vec();
    assert!(
        sampled.len() >= (ticks / CHECKSUM_INTERVAL) as usize / 2,
        "too few checksum samples: {}",
        sampled.len()
    );
    assert_eq!(replay.commands().len(), recorded_commands);

    let mut player = ReplayPlayer::new(replay);
    let mut replayed = Game::new(player.seed());
    let mut computed = Vec::new();
    while replayed.sim().tick < ticks {
        // A decided match stops advancing, so a zero-tick return must end the
        // loop instead of spinning on the remaining requested ticks.
        let ran = replayed.advance_with_after_tick(
            1.0 / 60.0,
            |tick| {
                player
                    .commands_for_tick(tick)
                    .into_iter()
                    .filter_map(|bytes| PlayerCommand::from_bytes(&bytes).ok())
                    .collect()
            },
            |game| {
                let tick = game.sim().tick;
                if sampled
                    .binary_search_by_key(&tick, |(recorded, _)| *recorded)
                    .is_ok()
                {
                    computed.push((tick, game.checksum()));
                }
            },
        );
        if ran == 0 {
            break;
        }
    }

    assert!(!computed.is_empty(), "the replay verified nothing");
    for (tick, hash) in &computed {
        if player.verify_checksum(*tick, *hash) != Some(true) {
            eprintln!("first replay mismatch at tick {tick}: computed {hash:#018x}");
            let expected = sampled
                .iter()
                .find(|(recorded, _)| recorded == tick)
                .map(|(_, hash)| *hash);
            eprintln!("                             expected {expected:?}");
            let main_log = game.command_log();
            let replay_log = replayed.command_log();
            let at = main_log
                .iter()
                .zip(replay_log)
                .position(|(a, b)| a != b)
                .unwrap_or(main_log.len().min(replay_log.len()));
            eprintln!(
                "command logs: main {} entries, replay {} entries, first diff at {at}",
                main_log.len(),
                replay_log.len()
            );
            eprintln!("  main   {:?}", main_log.get(at));
            eprintln!("  replay {:?}", replay_log.get(at));
            panic!("replay checksum mismatch at tick {tick}");
        }
    }
    // The main game may have run past `ticks` (the checkpoint continuation
    // advances it) and the replay stops at the first terminal tick, so compare
    // against the log prefix the replay actually covered.
    let covered = replayed.sim().tick;
    let expected_log: Vec<(u64, PlayerCommand)> = game
        .command_log()
        .iter()
        .filter(|(tick, _)| *tick <= covered)
        .copied()
        .collect();
    assert_eq!(
        expected_log.as_slice(),
        replayed.command_log(),
        "the replay applied a different command log up to tick {covered}"
    );
    assert_eq!(
        replayed.outcome(),
        game.outcome(),
        "the replay must reach the same result as the session it replays"
    );
}
