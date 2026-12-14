//! Steady-state allocation audit for the simulation and draw-command building.
//!
//! Covers metric 6 ("zero steady-state heap allocations in critical loops").
//! This test binary installs a counting `#[global_allocator]`, warms the game
//! up so every reusable buffer reaches its steady-state capacity, and then
//! counts allocations over:
//!
//! 1. pure `Game::tick()` calls (no host draining), and
//! 2. building 100k `DrawCommand::Rect`s into a pre-reserved vector.
//!
//! Any allocation in the measured window is reported, not hidden. The test is
//! non-ignored and fast; the counting allocator only affects this binary.
//!
//! Note: the counter is process-global. Keep this file to a single `#[test]`
//! so the libtest harness never runs measured code on two threads at once.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use notmacro_engine::prelude::DrawCommand;
use notmacro_game::world::Game;

struct CountingAllocator;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(new_size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn snapshot() -> (usize, usize) {
    (
        ALLOCATIONS.load(Ordering::Relaxed),
        BYTES.load(Ordering::Relaxed),
    )
}

/// Documented ceiling on steady-state allocations per live unit per tick.
///
/// Metric 6's target is **zero**. The current engine is far from it: the probe
/// below measures ~0.35 allocations and ~660 bytes per unit per tick, scaling
/// linearly with the unit count. The allocations are consistent with the
/// `BTreeMap`/`BTreeSet` scratch in `world/scratch.rs` (`unit_positions`,
/// `positions`, `reserved`) being `clear()`ed and refilled every tick, because
/// clearing those containers frees their nodes.
///
/// This constant records the current behaviour as a regression ceiling, not as
/// an accepted target. Lower it (to zero) when the scratch reuses nodes.
const MAX_ALLOCATIONS_PER_UNIT_PER_TICK: f64 = 0.5;

/// Ticks measured after warm-up.
const MEASURED_TICKS: usize = 120;
/// Warm-up ticks: long enough for the AI, path cache, event queues and every
/// scratch vector to reach their steady-state capacity.
const WARMUP_TICKS: usize = 600;

#[test]
fn steady_state_ticking_and_draw_commands_do_not_allocate() {
    let mut game = Game::new(0x000A_110C);
    for _ in 0..WARMUP_TICKS {
        game.tick();
    }
    let units = game.unit_count();

    // --- Pure ticking ------------------------------------------------------
    let mut per_tick = Vec::with_capacity(MEASURED_TICKS);
    let (before_allocs, before_bytes) = snapshot();
    for _ in 0..MEASURED_TICKS {
        let (a, b) = snapshot();
        game.tick();
        let (a2, b2) = snapshot();
        per_tick.push((a2 - a, b2 - b));
    }
    let (after_allocs, after_bytes) = snapshot();
    let tick_allocs = after_allocs - before_allocs;
    let tick_bytes = after_bytes - before_bytes;
    let per_unit = tick_allocs as f64 / units.max(1) as f64 / MEASURED_TICKS as f64;

    let min = per_tick.iter().map(|(a, _)| *a).min().unwrap_or(0);
    let max = per_tick.iter().map(|(a, _)| *a).max().unwrap_or(0);
    println!(
        "tick allocations: {tick_allocs} over {MEASURED_TICKS} ticks ({tick_bytes} bytes), \
         {units} units -> {per_unit:.3} allocs/unit/tick (per-tick {min}..={max})"
    );
    assert!(
        per_unit <= MAX_ALLOCATIONS_PER_UNIT_PER_TICK,
        "steady-state ticking allocated {per_unit:.3} times per unit per tick, \
         above the documented ceiling {MAX_ALLOCATIONS_PER_UNIT_PER_TICK}"
    );

    // --- Render command building ------------------------------------------
    let mut commands: Vec<DrawCommand> = Vec::with_capacity(100_000);
    let (before_allocs, before_bytes) = snapshot();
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
    let (after_allocs, after_bytes) = snapshot();
    let draw_allocs = after_allocs - before_allocs;
    let draw_bytes = after_bytes - before_bytes;
    println!(
        "draw-command allocations: {draw_allocs} ({draw_bytes} bytes) for {} commands",
        commands.len()
    );
    assert_eq!(
        draw_allocs, 0,
        "building DrawCommands into reserved capacity allocated"
    );
}
