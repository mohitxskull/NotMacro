//! One-frame press latch for the mouse buttons.
//!
//! winit delivers input events between frames, and a frame only samples the
//! current state. A press and release that both arrive between two frames
//! would otherwise be invisible in that snapshot, so a press is *latched*
//! until a frame has seen it.
//!
//! This latch exists only for [`InputState`](crate::context::InputState). The
//! ordered [`EngineEvent`](super::EngineEvent) stream reports the real press
//! and release transitions, so a latched synthetic press never appears there
//! as a second press.

/// Index of the left/right buttons in the fixed arrays.
const BUTTONS: usize = 2;

/// Physical button state plus the one-frame press latch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ButtonLatch {
    /// Physical state of each button.
    held: [bool; BUTTONS],
    /// A press that no frame has observed yet.
    latched: [bool; BUTTONS],
}

impl ButtonLatch {
    /// Records one button event (`index` must be below [`BUTTONS`]).
    pub(super) fn record(&mut self, index: usize, pressed: bool) {
        debug_assert!(index < BUTTONS, "button index out of range");
        self.held[index] = pressed;
        self.latched[index] |= pressed;
    }

    /// The state a frame should observe: physically held or a latched press.
    pub(super) fn effective(&self, index: usize) -> bool {
        self.held[index] || self.latched[index]
    }

    /// Marks every latched press as seen; call once per rendered frame.
    pub(super) fn frame_seen(&mut self) {
        self.latched = [false; BUTTONS];
    }

    /// Drops every state, held and latched; used when the window loses focus
    /// and the matching release events will never arrive.
    pub(super) fn release_all(&mut self) {
        self.held = [false; BUTTONS];
        self.latched = [false; BUTTONS];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_and_release_between_frames_is_still_seen() {
        let mut latch = ButtonLatch::default();
        latch.record(0, true);
        latch.record(0, false);
        assert!(
            latch.effective(0),
            "the press must survive until a frame sees it"
        );
        latch.frame_seen();
        assert!(!latch.effective(0), "the release applies after the frame");
    }

    #[test]
    fn a_held_button_stays_effective_across_frames() {
        let mut latch = ButtonLatch::default();
        latch.record(1, true);
        for _ in 0..3 {
            assert!(latch.effective(1));
            latch.frame_seen();
        }
        latch.record(1, false);
        assert!(!latch.effective(1));
    }

    #[test]
    fn buttons_are_independent() {
        let mut latch = ButtonLatch::default();
        latch.record(0, true);
        latch.frame_seen();
        latch.record(1, true);
        assert!(latch.effective(0) && latch.effective(1));
        latch.record(0, false);
        assert!(!latch.effective(0) && latch.effective(1));
    }

    #[test]
    fn losing_focus_drops_held_and_latched_state() {
        let mut latch = ButtonLatch::default();
        latch.record(0, true);
        latch.record(1, true);
        latch.record(1, false);
        latch.release_all();
        assert!(!latch.effective(0) && !latch.effective(1));
    }
}
