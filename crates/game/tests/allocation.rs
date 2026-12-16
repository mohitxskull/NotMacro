//! Steady-state allocation audit for the simulation and draw-command building.
//!
//! Covers metric 6 ("zero steady-state heap allocations in critical loops").
//! This test binary installs the engine's [`TrackingAllocator`], warms the game
//! up so every reusable buffer reaches its steady-state capacity, and then
//! measures allocations over pure `Game::tick()` calls and over building 100k
//! `DrawCommand::Rect`s into a pre-reserved vector.
//!
//! Every measured allocation is attributed to a named scope (`warmup`, `tick`,
//! `draw_commands`) and printed, so a regression names the phase it came from
//! instead of only reporting a total. The counter is process-global, so keep
//! this file to a single `#[test]`.

use std::alloc::System;

use notmacro_engine::mem::{
    counters, report, scope, AllocCounters, AllocReport, TrackingAllocator,
};
use notmacro_engine::prelude::DrawCommand;
use notmacro_game::world::Game;

#[global_allocator]
static ALLOCATOR: TrackingAllocator<System> = TrackingAllocator::new(System);

/// Difference between two counter snapshots as `(allocations, bytes)`.
fn delta(before: AllocCounters, after: AllocCounters) -> (usize, usize) {
    (
        after.allocations - before.allocations,
        after.bytes_allocated - before.bytes_allocated,
    )
}

/// Allocations attributed to `name` on this thread.
///
/// The process-wide counters also count allocations made by other threads
/// (the test harness's own machinery under load), so the zero-allocation
/// assertions use the per-thread scope totals: the claim is about the
/// simulation thread's measured loop.
fn scope_totals(report: &AllocReport, name: &str) -> (usize, usize) {
    report
        .scopes
        .iter()
        .find(|scope| scope.name == name)
        .map_or((0, 0), |scope| (scope.allocations, scope.bytes))
}

/// Ticks measured after warm-up.
///
/// Metric 6's target is **zero**, and the audit reports zero: every per-tick
/// working set is a reused buffer, a generation-stamped dense table, or an
/// in-place ECS query. The `BTreeMap`/`BTreeSet` scratch that used to be
/// cleared and refilled every tick is gone (clearing those frees their nodes,
/// which is what allocated), and the per-tick sorts are unstable, which does
/// not allocate.
const MEASURED_TICKS: usize = 120;
/// Warm-up ticks: long enough for the AI, path cache, event queues, ECS entity
/// allocator and every scratch vector to reach their steady-state capacity at
/// the 3,000-unit slice.
const WARMUP_TICKS: usize = 1_500;

#[test]
fn steady_state_ticking_and_draw_commands_do_not_allocate() {
    let mut game = Game::new(0x000A_110C);
    // Reusable event buffers, exactly like the app frame: drain every tick
    // without giving the queue's capacity away.
    let mut events = Vec::new();
    let mut build_events = Vec::new();
    {
        let _warmup = scope("warmup");
        for _ in 0..WARMUP_TICKS {
            game.tick();
            game.drain_events_into(&mut events);
            game.drain_build_events_into(&mut build_events);
        }
    }
    let units = game.unit_count();

    // --- Pure ticking ------------------------------------------------------
    let mut per_tick = Vec::with_capacity(MEASURED_TICKS);
    let before = counters();
    let tick_scope = scope("tick");
    for _ in 0..MEASURED_TICKS {
        let start = counters();
        game.tick();
        game.drain_events_into(&mut events);
        game.drain_build_events_into(&mut build_events);
        per_tick.push(delta(start, counters()));
    }
    let after = counters();
    drop(tick_scope);

    let (tick_allocs, tick_bytes) = delta(before, after);
    let (scoped_allocs, scoped_bytes) = scope_totals(&report(), "tick");
    let per_unit = scoped_allocs as f64 / units.max(1) as f64 / MEASURED_TICKS as f64;
    let min = per_tick.iter().map(|(a, _)| *a).min().unwrap_or(0);
    let max = per_tick.iter().map(|(a, _)| *a).max().unwrap_or(0);
    println!(
        "tick allocations: {scoped_allocs} in the measured scope over {MEASURED_TICKS} ticks \
         ({scoped_bytes} bytes), {units} units -> {per_unit:.3} allocs/unit/tick \
         (per-tick process-wide {min}..={max}; process-wide total {tick_allocs} / {tick_bytes} bytes)"
    );
    assert_eq!(
        scoped_allocs, 0,
        "steady-state ticking allocated {scoped_allocs} times ({scoped_bytes} bytes) on the \
         simulation thread over {MEASURED_TICKS} ticks (process-wide delta {tick_allocs})"
    );

    // --- Render command building ------------------------------------------
    let mut commands: Vec<DrawCommand> = Vec::with_capacity(100_000);
    let before = counters();
    let draw_scope = scope("draw_commands");
    for index in 0..100_000usize {
        commands.push(DrawCommand::Rect {
            x: (index % 256) as f32,
            y: (index / 256) as f32,
            w: 8.0,
            h: 8.0,
            rotation: 0.0,
            color: [1.0, 1.0, 1.0, 1.0],
            layer: (index % 4) as i32,
        });
    }
    let after = counters();
    drop(draw_scope);
    let (draw_allocs, draw_bytes) = delta(before, after);
    let (draw_scoped, draw_scoped_bytes) = scope_totals(&report(), "draw_commands");
    println!(
        "draw-command allocations: {draw_scoped} in the measured scope ({draw_scoped_bytes} bytes) \
         for {} commands (process-wide delta {draw_allocs} / {draw_bytes} bytes)",
        commands.len()
    );
    assert_eq!(
        draw_scoped, 0,
        "building DrawCommands into reserved capacity allocated"
    );

    // --- Attribution -------------------------------------------------------
    let report = report();
    println!();
    println!("allocation attribution (sorted by bytes)");
    println!("{:<16} {:>12} {:>14}", "scope", "allocs", "bytes");
    for line in &report.scopes {
        println!(
            "{:<16} {:>12} {:>14}",
            line.name, line.allocations, line.bytes
        );
    }
    println!(
        "totals: {} allocs, {} deallocs, {} bytes allocated, {} peak live",
        report.counters.allocations,
        report.counters.deallocations,
        report.counters.bytes_allocated,
        report.counters.peak_bytes,
    );
}
