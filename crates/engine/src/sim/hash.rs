//! Deterministic state checksum accumulator.

/// A tiny deterministic FNV-1a accumulator used for state checksums.
///
/// It has no randomness and no platform-dependent iteration order, so two
/// identical simulation runs always produce the same digest.
#[derive(Clone, Copy, Debug, Default)]
pub struct StateHash(u64);

impl StateHash {
    /// Starts a new hash (FNV-1a offset basis).
    pub fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Mixes a `u64` into the digest.
    pub fn add_u64(&mut self, value: u64) -> &mut Self {
        self.0 ^= value;
        self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        self
    }

    /// Mixes a `u128` into the digest as two `u64` halves (low, then high).
    pub fn add_u128(&mut self, value: u128) -> &mut Self {
        self.add_u64(value as u64);
        self.add_u64((value >> 64) as u64)
    }

    /// Mixes an `i64` into the digest (via its bit pattern).
    pub fn add_i64(&mut self, value: i64) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes an `i32` into the digest.
    pub fn add_i32(&mut self, value: i32) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes a `u32` into the digest.
    pub fn add_u32(&mut self, value: u32) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes a `u8` into the digest.
    pub fn add_u8(&mut self, value: u8) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes a `bool` into the digest.
    pub fn add_bool(&mut self, value: bool) -> &mut Self {
        self.add_u8(u8::from(value))
    }

    /// Returns the final 64-bit digest.
    pub fn finish(self) -> u64 {
        self.0
    }
}
