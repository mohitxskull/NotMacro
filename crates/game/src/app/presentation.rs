//! Deterministic, tick-driven presentation animation.
//!
//! Rendering is allowed to be expressive as long as it never feeds back into
//! the simulation. These animations are driven by the simulation tick through
//! [`notmacro_engine::anim::Animator`]: one `update` per elapsed tick, no wall
//! clock and no frame-rate dependence. Replaying the same tick sequence always
//! selects the same frames.

use notmacro_engine::anim::{AnimationClip, Animator};
use notmacro_engine::procedural::UvRect;

/// Frames in the selection-pulse clip.
const PULSE_FRAMES: usize = 8;
/// Ticks each pulse frame is held.
const PULSE_TICKS_PER_FRAME: u32 = 3;
/// Frames in the movement-bob clip.
const BOB_FRAMES: usize = 6;
/// Ticks each bob frame is held.
const BOB_TICKS_PER_FRAME: u32 = 2;

/// Vertical sprite offsets (in pixels) for each bob frame.
const BOB_OFFSETS: [f32; BOB_FRAMES] = [0.0, -1.0, -2.0, -1.0, 0.0, 1.0];

/// Builds a clip whose frames are just an ordered index.
///
/// Animation frames are [`UvRect`]s, but presentation here only needs the
/// frame *index*; the UV payload is a stable placeholder so the clip is a valid
/// animation.
fn indexed_clip(frames: usize, ticks_per_frame: u32) -> AnimationClip {
    AnimationClip::new(
        (0..frames)
            .map(|index| UvRect {
                u: index as f32,
                v: 0.0,
                du: 1.0,
                dv: 1.0,
            })
            .collect(),
        ticks_per_frame,
        true,
    )
}

/// Advances `animator` by `ticks`, skipping whole clip periods.
///
/// The clips loop, so advancing by `ticks % duration` reaches the same frame as
/// advancing every tick. That keeps a long stall (or a big tick jump after
/// loading) from becoming an O(ticks) loop.
fn advance(animator: &mut Animator, ticks: u64) {
    let period = animator.clip.duration_ticks().max(1);
    for _ in 0..ticks % period {
        animator.update();
    }
}

/// Presentation animations for the world view.
pub(super) struct Presentation {
    pulse: Animator,
    bob: Animator,
    /// Simulation tick the animators were last synced to.
    tick: u64,
}

impl Presentation {
    /// Creates the animations at tick zero.
    pub(super) fn new() -> Self {
        Self {
            pulse: Animator::new(indexed_clip(PULSE_FRAMES, PULSE_TICKS_PER_FRAME)),
            bob: Animator::new(indexed_clip(BOB_FRAMES, BOB_TICKS_PER_FRAME)),
            tick: 0,
        }
    }

    /// Advances to `tick`, one animation update per elapsed simulation tick.
    ///
    /// Going backwards (a restart or a fresh replay) rewinds both animators to
    /// tick zero first, so the frames depend only on the ticks since the last
    /// reset.
    pub(super) fn sync(&mut self, tick: u64) {
        if tick < self.tick {
            self.pulse.reset();
            self.bob.reset();
            self.tick = 0;
        }
        let elapsed = tick - self.tick;
        advance(&mut self.pulse, elapsed);
        advance(&mut self.bob, elapsed);
        self.tick = tick;
    }

    /// Current frame of the selection pulse.
    pub(super) fn pulse_frame(&self) -> usize {
        self.pulse.frame_index().unwrap_or(0)
    }

    /// Selection-glow strength in `0.0..=1.0`, a triangle wave over the pulse.
    pub(super) fn selection_strength(&self) -> f32 {
        let frames = PULSE_FRAMES;
        let t = self.pulse_frame() as f32 / frames as f32;
        1.0 - (2.0 * t - 1.0).abs()
    }

    /// Current vertical bob offset in pixels.
    pub(super) fn bob_offset(&self) -> f32 {
        BOB_OFFSETS[self.bob.frame_index().unwrap_or(0)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_frame_advances_one_frame_per_hold() {
        let mut presentation = Presentation::new();
        assert_eq!(presentation.pulse_frame(), 0);
        presentation.sync(PULSE_TICKS_PER_FRAME as u64 - 1);
        assert_eq!(presentation.pulse_frame(), 0, "still holding frame 0");
        presentation.sync(PULSE_TICKS_PER_FRAME as u64);
        assert_eq!(presentation.pulse_frame(), 1);
        presentation.sync((PULSE_TICKS_PER_FRAME * 3) as u64);
        assert_eq!(presentation.pulse_frame(), 3);
    }

    #[test]
    fn pulse_loops_after_a_full_clip() {
        let period = (PULSE_FRAMES as u64) * u64::from(PULSE_TICKS_PER_FRAME);
        let mut presentation = Presentation::new();
        presentation.sync(period);
        assert_eq!(presentation.pulse_frame(), 0, "wraps back to frame 0");
        presentation.sync(period + 1);
        assert_eq!(presentation.pulse_frame(), 0, "next hold starts at 0");
    }

    #[test]
    fn syncing_incrementally_matches_one_big_jump() {
        let mut incremental = Presentation::new();
        for tick in 0..=200 {
            incremental.sync(tick);
        }
        let mut jumped = Presentation::new();
        jumped.sync(200);
        assert_eq!(incremental.pulse_frame(), jumped.pulse_frame());
        assert_eq!(incremental.bob_offset(), jumped.bob_offset());
    }

    #[test]
    fn syncing_the_same_tick_is_idempotent() {
        let mut presentation = Presentation::new();
        presentation.sync(37);
        let frame = presentation.pulse_frame();
        presentation.sync(37);
        assert_eq!(presentation.pulse_frame(), frame);
    }

    #[test]
    fn going_backwards_rewinds_to_tick_zero() {
        let mut presentation = Presentation::new();
        presentation.sync(53);
        assert_ne!(presentation.pulse_frame(), 0);
        presentation.sync(0);
        assert_eq!(presentation.pulse_frame(), 0);
        assert_eq!(presentation.bob_offset(), BOB_OFFSETS[0]);
    }

    #[test]
    fn bob_cycles_through_its_offsets() {
        let mut presentation = Presentation::new();
        let mut seen = Vec::new();
        for frame in 0..BOB_FRAMES {
            presentation.sync((frame as u64) * u64::from(BOB_TICKS_PER_FRAME));
            seen.push(presentation.bob_offset());
        }
        assert_eq!(seen, BOB_OFFSETS.to_vec());
    }
}
