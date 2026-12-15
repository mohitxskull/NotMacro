//! Criterion microbenchmarks for the game's hot, headless primitives.
//!
//! Dev-only: `criterion` is a dev-dependency and never reaches the game
//! binary. Everything measured here is public API: the deterministic checksum,
//! the hierarchical `Game::find_path` query, flow-field generation through
//! `Game::issue_move`, and a full simulation tick.
//!
//! ```text
//! cargo bench -p notmacro-game
//! cargo xtask bench-check        # compare with the committed baseline
//! ```

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};

use notmacro_game::world::{Game, PlayerCommand, MAP_H, MAP_W};

fn world_benches(c: &mut Criterion) {
    let mut game = Game::new(7);
    for _ in 0..100 {
        game.tick();
    }

    let mut group = c.benchmark_group("game.world");

    // Whole-state checksum: sorted rows plus the parallel unit-row pass.
    group.bench_function("checksum", |b| {
        b.iter(|| black_box(game.checksum()));
    });

    // Hierarchical component-graph query (long-range reachability + route).
    group.bench_function("find_path", |b| {
        b.iter(|| black_box(game.find_path((1, 1), (MAP_W - 2, MAP_H - 2))));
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
    group.bench_function("flow_field", |b| {
        b.iter(|| {
            target = (target + 37) % 180;
            black_box(game.issue_move(20 + target, 20 + (target * 3) % 180));
        });
    });

    // One full fixed tick: command phase plus every scheduled system.
    group.bench_function("tick", |b| {
        b.iter(|| game.tick());
    });

    group.finish();
}

/// Fog-heavy tick: the army is marched back and forth so every vision disc is
/// removed and re-added each tick (the two flow fields stay cached).
fn fog_benches(c: &mut Criterion) {
    let mut game = Game::new(7);
    game.push_command(PlayerCommand::Select {
        x0: 0,
        y0: 0,
        x1: MAP_W - 1,
        y1: MAP_H - 1,
    });
    game.tick();

    let targets = [(60, 128), (196, 128)];
    let mut flip = 0usize;
    let mut group = c.benchmark_group("game.fog");
    group.bench_function("moving_army_tick", |b| {
        b.iter(|| {
            let (x, y) = targets[flip];
            flip ^= 1;
            game.push_command(PlayerCommand::Move { x, y });
            game.tick();
            black_box(game.is_visible(128, 128));
        });
    });
    group.finish();
}

criterion_group!(benches, world_benches, fog_benches);
criterion_main!(benches);
