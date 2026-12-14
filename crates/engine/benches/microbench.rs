//! Dependency-free microbenchmarks for the engine's hot, headless primitives.
//!
//! Uses only `std::time::Instant` (no criterion): each case is warmed up, run
//! for a fixed iteration count and reported as `name`, `iterations` and
//! `ns/op`.
//!
//! ```text
//! cargo run --release --example microbench -p notmacro-engine
//! ```
//!
//! Only publicly reachable primitives are measured. The renderer's internal
//! `Batcher::rebuild` is crate-private (and needs GL setup), so it cannot be
//! timed from an example; the batching cost it dominates is exercised by the
//! windowed `bench` example instead.

use std::hint::black_box;
use std::time::Instant;

use notmacro_engine::anim::{AnimationClip, Animator};
use notmacro_engine::jobs::par_map_deterministic;
use notmacro_engine::persistence::SectionedSave;
use notmacro_engine::procedural::UvRect;
use notmacro_engine::renderer::DrawCommand;
use notmacro_engine::sim::StateHash;

/// Times `op` for `iterations` runs (after a short warm-up) and prints one line.
fn bench(name: &str, iterations: u64, mut op: impl FnMut()) {
    for _ in 0..iterations.min(16) {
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
    println!("NotMacro engine microbenchmarks (std::time only)");
    println!("{:<22} {:>9}       {:>12}", "name", "iterations", "ns/op");

    // Deterministic state hashing: the checksum primitive every game uses.
    let words: Vec<u64> = (0..8192).map(|i| i as u64 * 0x9E37_79B9).collect();
    bench("sim.state_hash", 2_000, || {
        let mut hash = StateHash::new();
        for &word in &words {
            hash.add_u64(word);
        }
        black_box(hash.finish());
    });

    // Index-addressed parallel map: deterministic for any worker count.
    let items: Vec<u64> = (0..4096).collect();
    bench("jobs.par_map_4w", 500, || {
        let out = par_map_deterministic(&items, 4, |index, value| index as u64 ^ value);
        black_box(out.len());
    });

    // Tick-driven animation frame selection.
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
    bench("anim.animator_update", 2_000_000, || {
        animator.update();
        black_box(animator.frame_index());
    });

    // Sectioned save encoding: 32 sections of 256 bytes.
    let mut save = SectionedSave::new(0xDEAD_BEEF, 1234);
    for key in 0..32 {
        save.insert(key, vec![key as u8; 256]);
    }
    bench("persist.sectioned_encode", 2_000, || {
        black_box(save.to_bytes().expect("encode").len());
    });

    let encoded = save.to_bytes().expect("encode");
    bench("persist.sectioned_decode", 2_000, || {
        let decoded = SectionedSave::from_bytes(&encoded).expect("valid save");
        black_box(decoded.len());
    });

    // CPU-side render command building: 100k `Rect`s into reserved capacity.
    // `Renderer::submit` and `Batcher::rebuild` are crate-private and need a GL
    // context, so the real batched path (CPU ordering + GPU draws) is measured
    // by the windowed `instancing` example:
    //   cargo run --release --example instancing -p notmacro-engine -- --entities 100000
    // This case isolates the headless command-list cost.
    let mut commands: Vec<DrawCommand> = Vec::with_capacity(100_000);
    bench("render.build_100k", 50, || {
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
}
