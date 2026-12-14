//! Headless animation demo: builds clips and steps an [`Animator`] tick by tick.
//!
//! This exercises the otherwise dormant [`notmacro_engine::anim`] module
//! without a window or GPU: it prints the atlas frame selected on each tick,
//! shows a looping clip wrapping around, and lists a named [`AnimationSet`].
//!
//! ```text
//! cargo run --example animation -p notmacro-engine
//! ```

use notmacro_engine::anim::{AnimationClip, AnimationSet, Animator};
use notmacro_engine::procedural::UvRect;

/// One atlas frame: a column in a 4-wide strip.
fn frame(column: usize) -> UvRect {
    UvRect {
        u: column as f32 * 0.25,
        v: 0.0,
        du: 0.25,
        dv: 1.0,
    }
}

fn main() {
    let clip = AnimationClip::new((0..4).map(frame).collect(), 4, true);
    println!(
        "clip: {} frames, {} ticks per pass, looping = {}",
        clip.frame_count(),
        clip.duration_ticks(),
        clip.looping(),
    );

    let mut animator = Animator::new(clip);
    // Step a little past one full pass to show the wrap back to frame 0.
    for tick in 0..=16 {
        let index = animator.frame_index().unwrap_or(0);
        let uv = animator.current_frame().expect("non-empty clip");
        println!(
            "tick {tick:>2} | frame {index} | u {:.2}..{:.2}",
            uv.u,
            uv.u + uv.du,
        );
        animator.update();
    }

    let mut set = AnimationSet::new();
    set.insert("idle", AnimationClip::new(vec![frame(0)], 1, true));
    set.insert(
        "walk",
        AnimationClip::new(vec![frame(0), frame(1)], 2, true),
    );
    println!("animation set: {} clips", set.len());
    if let Some(walk) = set.get("walk") {
        println!("walk: {} frames", walk.frame_count());
    }
}
