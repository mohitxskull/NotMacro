//! A double-buffered transient arena.
//!
//! Frame `N` allocates into one buffer while frame `N - 1` stays readable in
//! the other. [`TransientArena::begin_frame`] flips the buffers, so the oldest
//! frame is reclaimed exactly when a new one starts and the previous frame's
//! data remains valid until then.

use std::mem::{align_of, size_of};

use super::arena::Arena;

/// Two bump arenas used alternately, one per frame or tick.
#[derive(Debug)]
pub struct TransientArena {
    buffers: [Arena; 2],
    current: usize,
}

impl TransientArena {
    /// Create both buffers with the given initial capacity.
    pub fn new(capacity: usize) -> Self {
        Self {
            buffers: [Arena::new(capacity), Arena::new(capacity)],
            current: 0,
        }
    }

    /// Start a new frame.
    ///
    /// The buffer that held the previous frame becomes readable through
    /// [`TransientArena::previous`]; the one before it is reset and reused.
    pub fn begin_frame(&mut self) {
        self.current ^= 1;
        self.buffers[self.current].reset();
    }

    /// Allocate raw bytes in the current frame.
    pub fn alloc_bytes(&mut self, size: usize, align: usize) -> Option<&mut [u8]> {
        self.buffers[self.current].alloc_bytes(size, align)
    }

    /// Allocate a typed value in the current frame.
    pub fn alloc<T: Copy>(&mut self, value: T) -> Option<&mut T> {
        let bytes = self.alloc_bytes(size_of::<T>(), align_of::<T>())?;
        let pointer = bytes.as_mut_ptr().cast::<T>();
        // SAFETY: the slice is at least `size_of::<T>()` bytes and aligned for
        // `T`; writing one value initialises it exactly once.
        unsafe {
            pointer.write(value);
            Some(&mut *pointer)
        }
    }

    /// Reset the previous frame explicitly, dropping its data early.
    pub fn reset_previous(&mut self) {
        self.buffers[self.current ^ 1].reset();
    }

    /// Data allocated in the previous frame (still valid until the next begin).
    pub fn previous(&self) -> &[u8] {
        self.buffers[self.current ^ 1].as_slice()
    }

    /// Data allocated so far in the current frame.
    pub fn current(&self) -> &[u8] {
        self.buffers[self.current].as_slice()
    }

    /// Capacity of `[previous, current]`.
    pub fn capacities(&self) -> [usize; 2] {
        [
            self.buffers[self.current ^ 1].capacity(),
            self.buffers[self.current].capacity(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::TransientArena;

    #[test]
    fn previous_frame_survives_one_begin_then_is_reclaimed() {
        let mut arena = TransientArena::new(64);
        arena.alloc(11u32).expect("alloc");
        arena.alloc(22u32).expect("alloc");
        assert_eq!(arena.current().len(), 8);

        arena.begin_frame();
        assert_eq!(arena.previous().len(), 8, "frame 0 is still readable");
        arena.alloc(33u32).expect("alloc");
        assert_eq!(arena.current().len(), 4);

        arena.begin_frame();
        assert_eq!(arena.previous().len(), 4, "only frame 1 survives");
        let values: Vec<u32> = arena
            .previous()
            .chunks_exact(4)
            .map(|chunk| u32::from_ne_bytes(chunk.try_into().expect("4 bytes")))
            .collect();
        assert_eq!(values, [33]);
    }

    #[test]
    fn no_allocation_after_warmup() {
        let mut arena = TransientArena::new(4);
        for value in 0..4u32 {
            arena.alloc(value).expect("alloc");
            arena.begin_frame();
        }
        let warm = arena.capacities();
        for value in 0..16u32 {
            arena.alloc(value).expect("alloc");
            arena.begin_frame();
        }
        assert_eq!(arena.capacities(), warm, "capacities must stabilise");
    }
}
