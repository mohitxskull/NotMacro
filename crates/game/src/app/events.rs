//! Ordered input transitions queued from the engine event stream.
//!
//! The engine delivers [`EngineEvent`]s in platform order between frames. The
//! app keeps the input ones in an [`InputQueue`] and drains it exactly once per
//! frame. Continuous state (panning, zoom keys, the UI pointer) still comes
//! from the engine's held-state snapshot; this queue is what preserves edges
//! such as a tap that began and ended between two frames.
//!
//! # Overflow policy
//!
//! The queue holds at most [`QUEUE_CAPACITY`] transitions. When it is full,
//! [`InputQueue::push`] drops the *oldest* transition to make room for the new
//! one. Recent input is what the next frame must react to, and dropping whole
//! old transitions keeps the stream ordered. A burst longer than the capacity
//! is pathological; focus loss clears the queue outright, so stale transitions
//! can never outlive their gesture.
//!
//! Cursor motion is deliberately **not** queued: the engine's held-state
//! snapshot already carries the latest cursor, and a high-polling mouse can
//! produce hundreds of moves between frames, which would evict real
//! transitions from the bounded queue. Pointer transitions therefore carry
//! their own press-time position. Key transitions carry no modifier state;
//! no current shortcut is modifier-sensitive, and pointer transitions carry
//! the modifiers held at press time.

use std::collections::VecDeque;

use notmacro_engine::prelude::{EngineEvent, KeyCode, MouseButton, Vec2};

/// Modifier keys held when an input transition was generated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Modifiers {
    pub(super) shift: bool,
    pub(super) control: bool,
    pub(super) alt: bool,
    pub(super) super_key: bool,
}

/// One ordered input transition.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum InputEvent {
    /// A physical key changed state; `repeat` marks OS auto-repeat.
    Key {
        key: KeyCode,
        pressed: bool,
        repeat: bool,
    },
    /// A mouse button changed state at `position` (window pixels) with the
    /// modifiers held at that moment.
    Pointer {
        button: MouseButton,
        pressed: bool,
        position: Vec2,
        modifiers: Modifiers,
    },
    /// The wheel moved by `delta` lines.
    Wheel { delta: f32 },
    /// The window gained or lost focus.
    Focused(bool),
    /// The modifier state changed.
    ModifiersChanged(Modifiers),
}

impl InputEvent {
    /// Maps an engine event to the input transition the app cares about.
    ///
    /// Returns `None` for non-input events (resize, close request, ...).
    pub(super) fn from_engine(event: &EngineEvent) -> Option<Self> {
        match event {
            EngineEvent::KeyboardInput {
                key,
                pressed,
                repeat,
            } => Some(Self::Key {
                key: *key,
                pressed: *pressed,
                repeat: *repeat,
            }),
            EngineEvent::MouseInput {
                button,
                pressed,
                x,
                y,
                modifiers,
            } => Some(Self::Pointer {
                button: *button,
                pressed: *pressed,
                position: Vec2::new(*x, *y),
                modifiers: Modifiers {
                    shift: modifiers.shift,
                    control: modifiers.control,
                    alt: modifiers.alt,
                    super_key: modifiers.super_key,
                },
            }),
            EngineEvent::MouseWheel { delta } => Some(Self::Wheel { delta: *delta }),
            EngineEvent::Focused(focused) => Some(Self::Focused(*focused)),
            EngineEvent::ModifiersChanged {
                shift,
                control,
                alt,
                super_key,
            } => Some(Self::ModifiersChanged(Modifiers {
                shift: *shift,
                control: *control,
                alt: *alt,
                super_key: *super_key,
            })),
            EngineEvent::CloseRequested
            | EngineEvent::Resized { .. }
            | EngineEvent::ScaleFactorChanged { .. }
            | EngineEvent::CursorMoved { .. } => None,
        }
    }

    /// The key of a fresh (non-repeat) press, if this is one.
    pub(super) fn key_press(&self) -> Option<KeyCode> {
        match self {
            Self::Key {
                key,
                pressed: true,
                repeat: false,
            } => Some(*key),
            _ => None,
        }
    }
}

/// Maximum transitions kept between frames.
pub(super) const QUEUE_CAPACITY: usize = 256;

/// Bounded FIFO of input transitions.
///
/// See the module docs for the overflow policy.
pub(super) struct InputQueue {
    events: VecDeque<InputEvent>,
}

impl Default for InputQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl InputQueue {
    /// Creates an empty queue sized for [`QUEUE_CAPACITY`].
    pub(super) fn new() -> Self {
        Self {
            events: VecDeque::with_capacity(QUEUE_CAPACITY),
        }
    }

    /// Appends `event`, dropping the oldest transition when the queue is full.
    pub(super) fn push(&mut self, event: InputEvent) {
        if self.events.len() == QUEUE_CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    /// Removes and returns the oldest transition.
    pub(super) fn pop(&mut self) -> Option<InputEvent> {
        self.events.pop_front()
    }

    /// Drops every queued transition.
    pub(super) fn clear(&mut self) {
        self.events.clear();
    }

    /// Number of queued transitions.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether no transition is queued.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use notmacro_engine::prelude::{EngineEvent, KeyCode, MouseButton, Vec2};

    use super::{InputEvent, InputQueue, Modifiers, QUEUE_CAPACITY};

    fn key(key: KeyCode, pressed: bool) -> InputEvent {
        InputEvent::Key {
            key,
            pressed,
            repeat: false,
        }
    }

    #[test]
    fn engine_input_events_become_transitions() {
        let press = EngineEvent::MouseInput {
            button: MouseButton::Right,
            pressed: true,
            x: 12.0,
            y: 34.0,
            modifiers: notmacro_engine::prelude::Modifiers {
                shift: true,
                ..Default::default()
            },
        };
        let Some(InputEvent::Pointer {
            button,
            pressed,
            position,
            modifiers,
        }) = InputEvent::from_engine(&press)
        else {
            panic!("mouse input must map to a pointer transition");
        };
        assert_eq!(button, MouseButton::Right);
        assert!(pressed);
        assert_eq!(position, Vec2::new(12.0, 34.0));
        assert!(modifiers.shift);

        assert!(
            InputEvent::from_engine(&EngineEvent::CloseRequested).is_none(),
            "non-input events are not queued"
        );
        // Cursor motion is not queued: the held snapshot is authoritative and
        // a high-polling mouse must not evict real transitions.
        assert!(InputEvent::from_engine(&EngineEvent::CursorMoved { x: 1.0, y: 2.0 }).is_none());
    }

    #[test]
    fn modifiers_changed_becomes_a_transition() {
        let event = EngineEvent::ModifiersChanged {
            shift: false,
            control: true,
            alt: false,
            super_key: true,
        };
        assert_eq!(
            InputEvent::from_engine(&event),
            Some(InputEvent::ModifiersChanged(Modifiers {
                shift: false,
                control: true,
                alt: false,
                super_key: true,
            }))
        );
    }

    #[test]
    fn the_queue_preserves_order() {
        let mut queue = InputQueue::new();
        queue.push(key(KeyCode::F3, true));
        queue.push(key(KeyCode::F3, false));
        queue.push(key(KeyCode::F4, true));
        assert_eq!(queue.pop(), Some(key(KeyCode::F3, true)));
        assert_eq!(queue.pop(), Some(key(KeyCode::F3, false)));
        assert_eq!(queue.pop(), Some(key(KeyCode::F4, true)));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn overflow_drops_the_oldest_transition() {
        let mut queue = InputQueue::new();
        for i in 0..QUEUE_CAPACITY {
            queue.push(InputEvent::Key {
                key: KeyCode::F3,
                pressed: i % 2 == 0,
                repeat: false,
            });
        }
        let newest = InputEvent::Wheel { delta: 1.0 };
        queue.push(newest.clone());
        assert_eq!(queue.len(), QUEUE_CAPACITY);
        // The first transition is gone, the newest is kept at the back.
        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: KeyCode::F3,
                pressed: false,
                repeat: false,
            })
        );
        let mut last = None;
        while let Some(event) = queue.pop() {
            last = Some(event);
        }
        assert_eq!(last, Some(newest));
    }

    #[test]
    fn two_quick_taps_are_both_consumed() {
        let mut queue = InputQueue::new();
        for _ in 0..2 {
            queue.push(key(KeyCode::F3, true));
            queue.push(key(KeyCode::F3, false));
        }
        let mut presses = Vec::new();
        while let Some(event) = queue.pop() {
            if let Some(key) = event.key_press() {
                presses.push(key);
            }
        }
        assert_eq!(presses, vec![KeyCode::F3, KeyCode::F3]);
    }

    #[test]
    fn auto_repeat_is_not_a_fresh_press() {
        let repeat = InputEvent::Key {
            key: KeyCode::F3,
            pressed: true,
            repeat: true,
        };
        assert_eq!(repeat.key_press(), None);
    }

    #[test]
    fn clear_drops_stale_transitions() {
        let mut queue = InputQueue::new();
        queue.push(key(KeyCode::Escape, true));
        queue.push(key(KeyCode::Escape, false));
        queue.clear();
        assert!(queue.is_empty());
    }
}
