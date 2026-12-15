//! Ignored 30k-unit measurement harness for the combat hot path.
//!
//! Not a correctness test: it exists so a perf change can be measured before
//! and after on the same machine. Run it in release mode:
//!
//! ```text
//! cargo test --release -p notmacro-game --lib -- --ignored --nocapture combat_30k
//! ```

use std::time::Instant;

use crate::world::Game;

/// Target unit count for the scale measurement.
const TARGET_UNITS: usize = 30_000;
/// Measured ticks after warm-up.
const MEASURED_TICKS: u32 = 300;

#[test]
#[ignore = "scale measurement; run with --release --ignored --nocapture"]
fn combat_30k_tick_cost() {
    let mut game = Game::new(7);
    let base = game.unit_count();
    assert!(base < TARGET_UNITS);
    game.stress_spawn(TARGET_UNITS - base);
    assert!(game.unit_count() >= TARGET_UNITS);

    // Warm up caches, spatial buffers and projectile churn.
    for _ in 0..10 {
        game.tick();
    }
    let units = game.unit_count();
    let projectiles = game.projectile_count();

    game.profiler().reset();
    let start = Instant::now();
    for _ in 0..MEASURED_TICKS {
        game.tick();
    }
    let per_tick = start.elapsed().as_secs_f64() * 1000.0 / f64::from(MEASURED_TICKS);
    eprintln!("combat scale: {units} units, {projectiles} projectiles, {per_tick:.3} ms/tick");
    let ticks = f64::from(MEASURED_TICKS);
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
