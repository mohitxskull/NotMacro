//! Criterion microbenchmarks for the engine's hot, headless primitives.
//!
//! This is dev-only tooling: `criterion` is a dev-dependency, so none of it
//! reaches the library or its consumers. Keeping it out of `[dependencies]` is
//! how the "dependency-free engine" ethos is preserved without giving up
//! statistically meaningful measurements and regression tracking.
//!
//! The batching benchmark needs the non-default `bench` feature (it exposes one
//! doc-hidden CPU entry point instead of making the batcher public):
//!
//! ```text
//! cargo bench -p notmacro-engine --features bench
//! ```
//!
//! Criterion writes one `estimates.json` per benchmark under
//! `target/criterion/`; `cargo xtask bench-check` compares them with the
//! committed baseline and fails on a regression (see `xtask/README.md`).

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};

use notmacro_engine::anim::{AnimationClip, Animator};
use notmacro_engine::jobs::{par_map_deterministic, par_map_in, JobPool};
use notmacro_engine::persistence::SectionedSave;
use notmacro_engine::procedural::UvRect;
use notmacro_engine::renderer::DrawCommand;
use notmacro_engine::sim::{Simulation, StateHash};

/// Fixed-tick clock advance and the deterministic state checksum.
fn sim_benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("engine.sim");

    group.bench_function("tick", |b| {
        let mut sim = Simulation::new(7);
        b.iter(|| {
            sim.step_due_ticks(1.0 / 60.0);
            black_box(sim.tick);
        });
    });

    let words: Vec<u64> = (0..8192).map(|i| i as u64 * 0x9E37_79B9).collect();
    group.bench_function("state_hash", |b| {
        b.iter(|| {
            let mut hash = StateHash::new();
            for &word in &words {
                hash.add_u64(word);
            }
            black_box(hash.finish());
        });
    });

    group.finish();
}

/// Index-addressed parallel map: deterministic for any worker count.
fn jobs_benches(c: &mut Criterion) {
    let items: Vec<u64> = (0..4096).collect();
    let mut group = c.benchmark_group("engine.jobs");
    group.throughput(Throughput::Elements(items.len() as u64));
    // An owned pool, so `par_map_4w` measures four lanes: the shared pool is
    // sized to the machine, which made the old number depend on the host's
    // core count despite the name.
    let pool = JobPool::new(4);
    group.bench_function("par_map_4w", |b| {
        b.iter(|| {
            let out = par_map_in(&pool, &items, |index, value| index as u64 ^ value);
            black_box(out.len());
        });
    });
    // The shared-pool path is what the game's unit-row checksum calls.
    group.bench_function("par_map_shared", |b| {
        b.iter(|| {
            let out = par_map_deterministic(&items, 4, |index, value| index as u64 ^ value);
            black_box(&out);
        });
    });
    group.finish();
}

/// Tick-driven animation frame selection.
fn anim_benches(c: &mut Criterion) {
    let clip = AnimationClip::new(
        (0..8)
            .map(|i| UvRect {
                u: i as f32,
                v: 0.0,
                du: 1.0,
                dv: 1.0,
            })
            .collect(),
        3,
        true,
    );
    let mut animator = Animator::new(clip);

    let mut group = c.benchmark_group("engine.anim");
    group.bench_function("animator_update", |b| {
        b.iter(|| {
            animator.update();
            black_box(animator.frame_index());
        });
    });
    group.finish();
}

/// Sectioned save encoding and decoding (32 sections of 256 bytes).
fn persistence_benches(c: &mut Criterion) {
    let mut save = SectionedSave::new(0xDEAD_BEEF, 1234);
    for key in 0..32u32 {
        save.insert(key, vec![key as u8; 256]);
    }
    let encoded = save.to_bytes().expect("encode");

    let mut group = c.benchmark_group("engine.persist");
    group.bench_function("sectioned_encode", |b| {
        b.iter(|| black_box(save.to_bytes().expect("encode").len()));
    });
    group.bench_function("sectioned_decode", |b| {
        b.iter(|| {
            let decoded = SectionedSave::from_bytes(&encoded).expect("valid save");
            black_box(decoded.len());
        });
    });
    group.finish();
}

/// CPU-side draw-command building and the batcher's bucket + radix sort.
fn render_benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("engine.render");

    group.throughput(Throughput::Elements(100_000));
    group.bench_function("build_100k", |b| {
        let mut commands: Vec<DrawCommand> = Vec::with_capacity(100_000);
        b.iter(|| {
            commands.clear();
            for index in 0..100_000usize {
                commands.push(DrawCommand::Rect {
                    x: (index % 256) as f32,
                    y: (index / 256) as f32,
                    w: 8.0,
                    h: 8.0,
                    rotation: 0.0,
                    color: [1.0; 4],
                    layer: (index % 4) as i32,
                });
            }
            black_box(commands.len());
        });
    });

    // Mixed layer/texture keys, the shape of a real sprite frame.
    #[cfg(feature = "bench")]
    {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let keys: Vec<(i32, u64)> = (0..10_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                ((state % 64) as i32, (state >> 32) % 512)
            })
            .collect();
        group.throughput(Throughput::Elements(keys.len() as u64));
        group.bench_function("batcher_rebuild_10k", |b| {
            b.iter(|| black_box(notmacro_engine::renderer::bench_rebuild(&keys)));
        });
    }

    group.finish();
}

criterion_group!(
    benches,
    sim_benches,
    jobs_benches,
    anim_benches,
    persistence_benches,
    render_benches
);
criterion_main!(benches);
