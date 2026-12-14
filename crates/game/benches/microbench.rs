//! Dependency-free microbenchmarks for the game's hot, headless primitives.
//!
//! Uses only `std::time::Instant` (no criterion): each case is warmed up, run
//! for a fixed iteration count and reported as `name`, `iterations` and
//! `ns/op`.
//!
//! ```text
//! cargo run --release --example microbench -p notmacro-game
//! ```
//!
//! Everything measured here is public API: the deterministic checksum, the
//! hierarchical `Game::find_path` query, a full simulation tick and flow-field
//! generation through `Game::issue_move`.

use std::hint::black_box;
use std::time::Instant;

use notmacro_game::world::{Game, PlayerCommand, MAP_H, MAP_W};

/// Times `op` for `iterations` runs (after a short warm-up) and prints one line.
fn bench(name: &str, iterations: u64, mut op: impl FnMut()) {
    for _ in 0..iterations.min(8) {
        op();
    }
    let start = Instant::now();
    for _ in 0..iterations {
        op();
    }
    let elapsed = start.elapsed();
    let ns_per_op = elapsed.as_nanos() as f64 / iterations as f64;
    println!("{name:<22} {iterations:>9} iters {ns_per_op:>12.1} ns/op");
}

fn main() {
    println!("NotMacro game microbenchmarks (std::time only)");
    println!("{:<22} {:>9}       {:>12}", "name", "iterations", "ns/op");

    let mut game = Game::new(7);
    for _ in 0..100 {
        game.tick();
    }

    // Whole-state checksum: sorted rows plus the parallel unit-row pass.
    bench("world.checksum", 200, || {
        black_box(game.checksum());
    });

    // Hierarchical component-graph query (long-range reachability + route).
    bench("world.find_path", 2_000, || {
        black_box(game.find_path((1, 1), (MAP_W - 2, MAP_H - 2)));
    });

    // Select the whole army so `issue_move` has units to order.
    game.push_command(PlayerCommand::Select {
        x0: 0,
        y0: 0,
        x1: MAP_W - 1,
        y1: MAP_H - 1,
    });
    game.tick();

    // Flow-field generation: each fresh destination evicts a cached field.
    let mut target = 0i32;
    bench("world.flow_field", 24, || {
        target = (target + 37) % 180;
        black_box(game.issue_move(20 + target, 20 + (target * 3) % 180));
    });

    // One full fixed tick: command phase plus every scheduled system.
    bench("world.tick", 500, || {
        game.tick();
    });
}
