//! Bump arenas for frame-scoped and per-system scratch memory.
//!
//! [`Arena`] hands out byte slices from one owned buffer; [`TypedArena`] does
//! the same for a concrete `T` and tracks the values it has handed out so they
//! can be iterated and dropped on reset. Both keep their capacity across
//! [`Arena::reset`] / [`TypedArena::reset`], so a warm arena never allocates
//! again as long as the working set does not grow.

use std::mem::MaybeUninit;

/// A bump allocator over an owned, zero-initialised byte buffer.
#[derive(Debug)]
pub struct Arena {
    buffer: Vec<u8>,
    offset: usize,
}

impl Arena {
    /// Create an arena that can hold `capacity` bytes before it grows.
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: vec![0; capacity],
            offset: 0,
        }
    }

    /// Allocate `size` bytes aligned to `align`.
    ///
    /// Returns `None` if `align` is not a power of two, the size/offset
    /// arithmetic overflows, or the buffer cannot grow to hold the request.
    /// The buffer grows geometrically when needed.
    pub fn alloc_bytes(&mut self, size: usize, align: usize) -> Option<&mut [u8]> {
        if align == 0 || !align.is_power_of_two() {
            return None;
        }
        // The aligned start is computed from the real address of the buffer,
        // so the returned slice is aligned no matter how the Vec was placed.
        let worst_case = self.offset.checked_add(size)?.checked_add(align - 1)?;
        if worst_case > self.buffer.len() && !self.grow(worst_case) {
            return None;
        }

        let base = self.buffer.as_ptr() as usize;
        let start = base.checked_add(self.offset)?;
        let aligned = start.checked_add(align - 1)? & !(align - 1);
        let relative = aligned - base;
        let end = relative.checked_add(size)?;
        if end > self.buffer.len() {
            // Recompute after a grow: the base address may have changed.
            if !self.grow(end) {
                return None;
            }
            return self.alloc_bytes(size, align);
        }
        self.offset = end;
        Some(&mut self.buffer[relative..end])
    }

    /// Reclaim every allocation, keeping the buffer capacity for reuse.
    pub fn reset(&mut self) {
        self.offset = 0;
    }

    /// Bytes handed out since the last reset.
    pub fn used(&self) -> usize {
        self.offset
    }

    /// Bytes currently owned by the arena.
    pub fn capacity(&self) -> usize {
        self.buffer.len()
    }

    /// The allocated region, in allocation order.
    pub fn as_slice(&self) -> &[u8] {
        &self.buffer[..self.offset]
    }

    /// Grows the buffer to hold at least `needed` bytes.
    ///
    /// Returns `false`, leaving the buffer unchanged, when the capacity cannot
    /// be reserved (an unsatisfiable size or an allocation failure).
    fn grow(&mut self, needed: usize) -> bool {
        let doubled = self.buffer.len().saturating_mul(2);
        let rounded = needed.checked_next_power_of_two().unwrap_or(needed);
        let target = rounded.max(doubled).max(16);
        let additional = target - self.buffer.len();
        if self.buffer.try_reserve(additional).is_err() {
            return false;
        }
        self.buffer.resize(target, 0);
        true
    }
}

/// A bump arena that hands out typed values and can iterate them.
#[derive(Debug)]
pub struct TypedArena<T> {
    slots: Vec<MaybeUninit<T>>,
    len: usize,
}

impl<T> TypedArena<T> {
    /// Create an empty typed arena.
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
        }
    }

    /// Allocate `value` and return its index handle.
    pub fn alloc(&mut self, value: T) -> Option<usize> {
        if self.len == self.slots.len() {
            self.slots.push(MaybeUninit::uninit());
        }
        let index = self.len;
        self.slots[index].write(value);
        self.len += 1;
        Some(index)
    }

    /// Allocate `value` and return a mutable reference to it.
    pub fn alloc_ref(&mut self, value: T) -> Option<&mut T> {
        let index = self.alloc(value)?;
        self.get_mut(index)
    }

    /// Borrow an allocated value by index.
    pub fn get(&self, index: usize) -> Option<&T> {
        if index < self.len {
            // SAFETY: indexes below `len` were written by `alloc`.
            Some(unsafe { self.slots[index].assume_init_ref() })
        } else {
            None
        }
    }

    /// Mutably borrow an allocated value by index.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index < self.len {
            // SAFETY: indexes below `len` were written by `alloc`.
            Some(unsafe { self.slots[index].assume_init_mut() })
        } else {
            None
        }
    }

    /// Iterate over every value allocated since the last reset.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        // SAFETY: the first `len` slots are initialised.
        self.slots[..self.len]
            .iter()
            .map(|slot| unsafe { slot.assume_init_ref() })
    }

    /// Mutably iterate over every value allocated since the last reset.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        // SAFETY: the first `len` slots are initialised.
        self.slots[..self.len]
            .iter_mut()
            .map(|slot| unsafe { slot.assume_init_mut() })
    }

    /// Number of live values.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when no value is live.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Slots owned by the arena (the high-water mark since creation).
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Drop every live value, keeping the slots for reuse.
    pub fn reset(&mut self) {
        while self.len > 0 {
            self.len -= 1;
            // SAFETY: each slot below the old `len` is initialised exactly once.
            unsafe { self.slots[self.len].assume_init_drop() };
        }
    }
}

impl<T> Default for TypedArena<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Drop for TypedArena<T> {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arena, TypedArena};

    #[test]
    fn arena_reuses_capacity_after_reset() {
        let mut arena = Arena::new(64);
        let capacity = arena.capacity();
        assert!(arena.alloc_bytes(32, 1).is_some());
        assert_eq!(arena.used(), 32);

        arena.reset();
        assert_eq!(arena.used(), 0);
        assert_eq!(arena.capacity(), capacity);
        assert!(arena.alloc_bytes(32, 1).is_some());
        assert_eq!(arena.capacity(), capacity, "reset must not shrink");
    }

    #[test]
    fn arena_returns_none_for_unsatisfiable_requests() {
        let mut arena = Arena::new(8);
        assert!(arena.alloc_bytes(usize::MAX, 1).is_none());
        assert!(
            arena.alloc_bytes(16, 16).is_some(),
            "a rejected request leaves the arena usable"
        );
    }

    #[test]
    fn arena_honours_alignment() {
        let mut arena = Arena::new(8);
        for _ in 0..8 {
            let slice = arena.alloc_bytes(1, 16).expect("allocation");
            assert_eq!(slice.as_ptr() as usize % 16, 0);
        }
    }

    #[test]
    fn arena_grows_then_stays_stable() {
        let mut arena = Arena::new(8);
        assert!(arena.alloc_bytes(100, 1).is_some());
        let grown = arena.capacity();
        assert!(grown >= 100);

        arena.reset();
        assert!(arena.alloc_bytes(100, 1).is_some());
        assert_eq!(arena.capacity(), grown, "no regrowth after reset");
    }

    #[test]
    fn typed_arena_reuses_slots_and_iterates() {
        let mut arena = TypedArena::new();
        let first = arena.alloc(10u32).expect("alloc");
        let second = arena.alloc(20u32).expect("alloc");
        assert_eq!(arena.get(first), Some(&10));
        assert_eq!(arena.get_mut(second), Some(&mut 20));

        let values: Vec<u32> = arena.iter().copied().collect();
        assert_eq!(values, [10, 20]);

        let capacity = arena.capacity();
        arena.reset();
        assert!(arena.is_empty());
        assert_eq!(arena.capacity(), capacity);

        arena.alloc(30u32).expect("alloc");
        assert_eq!(arena.iter().copied().collect::<Vec<_>>(), [30]);
        assert_eq!(arena.capacity(), capacity, "reset must keep slots");
    }
}
