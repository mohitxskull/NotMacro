//! Ignored scale-measurement harness for the combat hot path.
//!
//! Not a correctness test: it exists so a perf change can be measured before
//! and after on the same machine. Run it in release mode:
//!
//! ```text
//! cargo test --release -p notmacro-game --lib -- --ignored --nocapture combat_scale
//! ```
//!
//! The rung is selected with environment variables: `NOTMACRO_SCALE_UNITS`
//! (default 30 000) and `NOTMACRO_SCALE_TICKS` (default 300). For the 300k rung:
//!
//! ```text
//! $env:NOTMACRO_SCALE_UNITS = "300000"
//! cargo test --release -p notmacro-game --lib -- --ignored --nocapture combat_scale
//! ```

use std::time::Instant;

use notmacro_engine::mem::{counters, TrackingAllocator};

use crate::world::Game;

/// The engine's allocation counters are only populated when its tracking
/// allocator is installed; this test binary otherwise has none.
#[global_allocator]
static ALLOCATOR: TrackingAllocator<std::alloc::System> =
    TrackingAllocator::new(std::alloc::System);

/// Default unit count for the scale measurement.
const DEFAULT_UNITS: usize = 30_000;
/// Default measured ticks after warm-up.
const DEFAULT_TICKS: u32 = 300;

fn setting(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
}

#[test]
#[ignore = "scale measurement; run with --release --ignored --nocapture"]
fn combat_scale_tick_cost() {
    let target_units = setting("NOTMACRO_SCALE_UNITS")
        .map(|value| value as usize)
        .unwrap_or(DEFAULT_UNITS);
    let measured_ticks = setting("NOTMACRO_SCALE_TICKS")
        .map(|value| u32::try_from(value).unwrap_or(u32::MAX))
        .unwrap_or(DEFAULT_TICKS);

    let mut game = Game::new(7);
    let base = game.unit_count();
    assert!(base < target_units);
    game.stress_spawn(target_units - base);
    assert!(game.unit_count() >= target_units);

    // Warm up caches, spatial buffers and projectile churn. Drain the event
    // queues into reusable buffers every tick, exactly like the app frame: an
    // undrained queue grows without bound and would pollute the live-byte
    // measurement below.
    let mut events = Vec::new();
    let mut build_events = Vec::new();
    for _ in 0..10 {
        game.tick();
        game.drain_events_into(&mut events);
        game.drain_build_events_into(&mut build_events);
    }
    let units = game.unit_count();
    let projectiles = game.projectile_count();
    let warm = counters();

    game.profiler().reset();
    let start = Instant::now();
    for _ in 0..measured_ticks {
        game.tick();
        game.drain_events_into(&mut events);
        game.drain_build_events_into(&mut build_events);
    }
    let per_tick = start.elapsed().as_secs_f64() * 1000.0 / f64::from(measured_ticks);
    let after = counters();
    eprintln!(
        "scale: {units} units, {projectiles} projectiles, {per_tick:.3} ms/tick \
         (live {:.1} MiB, peak {:.1} MiB, warm {:.1} MiB)",
        after.live_bytes as f64 / (1024.0 * 1024.0),
        after.peak_bytes as f64 / (1024.0 * 1024.0),
        warm.live_bytes as f64 / (1024.0 * 1024.0),
    );
    let ticks = f64::from(measured_ticks);
    for sample in game.profiler().report().iter().take(10) {
        eprintln!(
            "  {:<18} {:>8.3} ms/tick  ({} calls, max {:.3} ms)",
            sample.name,
            sample.total_ns as f64 / 1.0e6 / ticks,
            sample.calls,
            sample.max_ns as f64 / 1.0e6
        );
    }
}
