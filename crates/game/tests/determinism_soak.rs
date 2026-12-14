//! Long-running determinism soak: same-seed replay and worker-count invariance.
//!
//! Covers metric 3 ("1,000,000 ticks without deterministic divergence") and
//! metric 4 ("identical results across worker counts"). Ignored by default
//! because it is slow; configure it with environment variables:
//!
//! ```text
//! # quick smoke (defaults): 10,000 ticks, checkpoint every 1,000
//! cargo test -p notmacro-game --test determinism_soak -- --ignored --nocapture
//!
//! # full million-tick soak
//! $env:NOTMACRO_SOAK_TICKS = "1000000"; $env:NOTMACRO_SOAK_CHECKPOINT = "10000"
//! cargo test -p notmacro-game --test determinism_soak --release -- --ignored --nocapture
//! ```
//!
//! `NOTMACRO_SOAK_SEED` selects the world seed. Two games are advanced in
//! lockstep from the same seed; at every checkpoint their checksums must match
//! (replay determinism) and the checksum must be identical for worker counts
//! 1/2/4/8 (parallel determinism).

use notmacro_game::world::Game;

/// Hard ceiling from the product metric, even if the env asks for more.
const MAX_TICKS: u64 = 1_000_000;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "long-running soak; run with --ignored (see the module docs)"]
fn soak_matches_across_replays_and_worker_counts() {
    let ticks = env_u64("NOTMACRO_SOAK_TICKS", 10_000).min(MAX_TICKS);
    let checkpoint = env_u64("NOTMACRO_SOAK_CHECKPOINT", 1_000).max(1);
    let seed = env_u64("NOTMACRO_SOAK_SEED", 0x5EED_5EED);

    let mut replay = Game::new(seed);
    let mut reference = Game::new(seed);
    let mut next_checkpoint = checkpoint;

    while replay.sim().tick < ticks {
        replay.tick();
        reference.tick();

        if replay.sim().tick < next_checkpoint {
            continue;
        }
        next_checkpoint += checkpoint;

        let expected = replay.checksum();
        assert_eq!(
            reference.checksum(),
            expected,
            "same-seed replay diverged at tick {}",
            replay.sim().tick
        );

        let sequential = replay.checksum_with_workers(1);
        assert_eq!(
            sequential,
            expected,
            "worker hint changed the checksum at tick {}",
            replay.sim().tick
        );
        for workers in [2, 4, 8] {
            assert_eq!(
                replay.checksum_with_workers(workers),
                sequential,
                "checksum diverged with {workers} workers at tick {}",
                replay.sim().tick
            );
        }
        eprintln!(
            "soak tick {:>8}  checksum {:#018x}  workers 1/2/4/8 agree",
            replay.sim().tick,
            expected
        );
    }

    eprintln!("soak passed: {ticks} ticks, seed {seed:#x}, checkpoint {checkpoint}");
}
