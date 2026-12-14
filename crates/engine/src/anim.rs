//! Deterministic, tick-driven sprite animation.
//!
//! Animation state advances only when [`Animator::update`] is called, so it is
//! fully reproducible from a fixed tick sequence: no wall clock, no timers and
//! no floating-point state. A clip is a list of [`UvRect`] atlas frames plus a
//! hold duration in ticks.

use crate::procedural::UvRect;

/// A sequence of atlas frames played back at a fixed tick rate.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationClip {
    /// Frames in playback order.
    frames: Vec<UvRect>,
    /// Ticks each frame is held. A value of 0 behaves as 1.
    ticks_per_frame: u32,
    /// Whether playback wraps to the first frame after the last.
    looping: bool,
}

impl AnimationClip {
    /// Build a clip from its frames, hold duration and looping flag.
    pub fn new(frames: Vec<UvRect>, ticks_per_frame: u32, looping: bool) -> Self {
        Self {
            frames,
            ticks_per_frame,
            looping,
        }
    }

    /// Frames in playback order.
    pub fn frames(&self) -> &[UvRect] {
        &self.frames
    }

    /// Ticks each frame is held (0 behaves as 1).
    pub fn ticks_per_frame(&self) -> u32 {
        self.ticks_per_frame
    }

    /// Whether playback wraps after the last frame.
    pub fn looping(&self) -> bool {
        self.looping
    }

    /// Number of frames in the clip.
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Total ticks for one full pass (0 for an empty clip).
    pub fn duration_ticks(&self) -> u64 {
        self.frames.len() as u64 * u64::from(self.ticks_per_frame.max(1))
    }
}

/// Plays an [`AnimationClip`], advancing exactly one tick per `update`.
#[derive(Clone, Debug, PartialEq)]
pub struct Animator {
    /// The clip being played.
    clip: AnimationClip,
    /// Ticks elapsed since the last reset.
    tick: u64,
    /// When false, [`Animator::update`] does nothing.
    playing: bool,
}

impl Animator {
    /// Start playing `clip` from tick 0.
    pub fn new(clip: AnimationClip) -> Self {
        Self {
            clip,
            tick: 0,
            playing: true,
        }
    }

    /// The clip being played.
    pub fn clip(&self) -> &AnimationClip {
        &self.clip
    }

    /// Replaces the clip and restarts from tick 0.
    pub fn set_clip(&mut self, clip: AnimationClip) {
        self.clip = clip;
        self.tick = 0;
    }

    /// Ticks elapsed since the last reset.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Whether the animator is advancing.
    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Advance one tick, unless paused or the clip has finished.
    pub fn update(&mut self) {
        if !self.playing || self.is_finished() {
            return;
        }
        self.tick += 1;
    }

    /// The frame index for the current tick, wrapping or clamping as needed.
    pub fn frame_index(&self) -> Option<usize> {
        let len = self.clip.frames.len();
        if len == 0 {
            return None;
        }
        let index = self.tick / u64::from(self.clip.ticks_per_frame.max(1));
        let index = if self.clip.looping {
            index % len as u64
        } else {
            index.min(len as u64 - 1)
        };
        Some(index as usize)
    }

    /// The UV rectangle of the current frame, if the clip has any frames.
    pub fn current_frame(&self) -> Option<UvRect> {
        self.frame_index()
            .and_then(|index| self.clip.frames.get(index).copied())
    }

    /// Return to the first frame. Does not change the playing flag.
    pub fn reset(&mut self) {
        self.tick = 0;
    }

    /// Pause or resume advancement.
    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
    }

    /// True when a non-looping clip has played every tick of its last frame.
    ///
    /// Always false for a looping clip with frames, and true for an empty clip.
    pub fn is_finished(&self) -> bool {
        if self.clip.frames.is_empty() {
            return true;
        }
        if self.clip.looping {
            return false;
        }
        self.tick >= self.clip.duration_ticks()
    }
}

/// A small named collection of clips, e.g. `"idle"`, `"walk"`, `"attack"`.
#[derive(Clone, Debug, Default)]
pub struct AnimationSet {
    clips: Vec<(String, AnimationClip)>,
}

impl AnimationSet {
    /// Create an empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a clip under `name`.
    pub fn insert(&mut self, name: impl Into<String>, clip: AnimationClip) {
        let name = name.into();
        if let Some(slot) = self.clips.iter_mut().find(|(n, _)| *n == name) {
            slot.1 = clip;
        } else {
            self.clips.push((name, clip));
        }
    }

    /// Look up a clip by name.
    pub fn get(&self, name: &str) -> Option<&AnimationClip> {
        self.clips
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, clip)| clip)
    }

    /// Number of stored clips.
    pub fn len(&self) -> usize {
        self.clips.len()
    }

    /// True when no clips are stored.
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{AnimationClip, AnimationSet, Animator};
    use crate::procedural::UvRect;

    fn uv(u: f32) -> UvRect {
        UvRect {
            u,
            v: 0.0,
            du: 0.1,
            dv: 0.1,
        }
    }

    fn clip(frames: usize, ticks_per_frame: u32, looping: bool) -> AnimationClip {
        AnimationClip::new(
            (0..frames).map(|i| uv(i as f32 * 0.1)).collect(),
            ticks_per_frame,
            looping,
        )
    }

    #[test]
    fn looping_wraps_around() {
        let mut animator = Animator::new(clip(3, 2, true));
        // 3 frames * 2 ticks = 6 ticks per pass.
        for _ in 0..6 {
            animator.update();
        }
        assert_eq!(animator.tick, 6);
        assert_eq!(animator.current_frame(), Some(uv(0.0)));
        assert!(!animator.is_finished());

        animator.update();
        assert_eq!(animator.current_frame(), Some(uv(0.0)));
    }

    #[test]
    fn non_looping_stops_on_last_frame() {
        let mut animator = Animator::new(clip(3, 2, false));
        for _ in 0..20 {
            animator.update();
        }
        // Tick is capped at the full duration (6), and the last frame shows.
        assert_eq!(animator.tick, 6);
        assert_eq!(animator.current_frame(), Some(uv(0.2)));
        assert!(animator.is_finished());
    }

    #[test]
    fn tick_timing_is_exact() {
        let mut animator = Animator::new(clip(4, 3, false));
        assert_eq!(animator.current_frame(), Some(uv(0.0)));
        for expected in [0usize, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3] {
            animator.update();
            assert_eq!(
                animator.frame_index(),
                Some(expected),
                "tick {}",
                animator.tick
            );
        }
        assert!(animator.is_finished());
    }

    #[test]
    fn paused_animator_does_not_advance() {
        let mut animator = Animator::new(clip(2, 1, true));
        animator.set_playing(false);
        animator.update();
        assert_eq!(animator.tick, 0);
        animator.set_playing(true);
        animator.update();
        assert_eq!(animator.tick, 1);
    }

    #[test]
    fn reset_returns_to_first_frame() {
        let mut animator = Animator::new(clip(2, 1, false));
        animator.update();
        animator.update();
        animator.reset();
        assert_eq!(animator.tick, 0);
        assert_eq!(animator.current_frame(), Some(uv(0.0)));
        assert!(!animator.is_finished());
    }

    #[test]
    fn empty_clip_is_finished() {
        let animator = Animator::new(clip(0, 1, true));
        assert_eq!(animator.current_frame(), None);
        assert!(animator.is_finished());
    }

    #[test]
    fn animation_set_stores_and_replaces() {
        let mut set = AnimationSet::new();
        assert!(set.is_empty());
        set.insert("idle", clip(2, 1, true));
        set.insert("walk", clip(4, 1, true));
        set.insert("walk", clip(6, 1, true));
        assert_eq!(set.len(), 2);
        assert_eq!(set.get("walk").map(AnimationClip::frame_count), Some(6));
        assert!(set.get("missing").is_none());
    }
}
