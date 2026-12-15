//! Deterministic state checksum accumulator.

/// FNV-1a 64-bit offset basis.
const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime.
const PRIME: u64 = 0x100_0000_01b3;

// One tag per hashed type, fed before the value's bytes. Without them a
// `u8` and a `u32` with the same numeric value (or `i32`/`i64`/`u64` for -1)
// would produce identical digests, so field sequences could collide by
// accident rather than by chance.
const TAG_U8: u8 = 0x01;
const TAG_BOOL: u8 = 0x02;
const TAG_U32: u8 = 0x03;
const TAG_I32: u8 = 0x04;
const TAG_U64: u8 = 0x05;
const TAG_I64: u8 = 0x06;
const TAG_U128: u8 = 0x07;

/// A tiny deterministic FNV-1a accumulator used for state checksums.
///
/// Values are hashed byte-wise, and every typed `add_*` call is prefixed with a
/// type tag, so `add_u32(1)` and `add_u8(1)` differ and a sequence of fields is
/// unambiguous about their widths. It has no randomness and no
/// platform-dependent iteration order (integers are fed little-endian), so two
/// identical simulation runs always produce the same digest.
///
/// This is a checksum, not a cryptographic hash: it detects accidental
/// divergence, not adversarial collisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateHash(u64);

impl Default for StateHash {
    /// Same starting point as [`StateHash::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl StateHash {
    /// Starts a new hash (FNV-1a offset basis).
    pub fn new() -> Self {
        Self(OFFSET_BASIS)
    }

    /// Folds one byte into the digest (the FNV-1a step).
    fn write(&mut self, byte: u8) {
        self.0 ^= u64::from(byte);
        self.0 = self.0.wrapping_mul(PRIME);
    }

    /// Folds a type tag followed by the value's little-endian bytes.
    fn write_tagged(&mut self, tag: u8, bytes: &[u8]) {
        self.write(tag);
        for &byte in bytes {
            self.write(byte);
        }
    }

    /// Mixes a `u64` into the digest.
    pub fn add_u64(&mut self, value: u64) -> &mut Self {
        self.write_tagged(TAG_U64, &value.to_le_bytes());
        self
    }

    /// Mixes a `u128` into the digest (as its full little-endian byte string,
    /// distinct from two separate `u64` fields).
    pub fn add_u128(&mut self, value: u128) -> &mut Self {
        self.write_tagged(TAG_U128, &value.to_le_bytes());
        self
    }

    /// Mixes an `i64` into the digest (via its two's-complement bit pattern).
    pub fn add_i64(&mut self, value: i64) -> &mut Self {
        self.write_tagged(TAG_I64, &value.to_le_bytes());
        self
    }

    /// Mixes an `i32` into the digest.
    pub fn add_i32(&mut self, value: i32) -> &mut Self {
        self.write_tagged(TAG_I32, &value.to_le_bytes());
        self
    }

    /// Mixes a `u32` into the digest.
    pub fn add_u32(&mut self, value: u32) -> &mut Self {
        self.write_tagged(TAG_U32, &value.to_le_bytes());
        self
    }

    /// Mixes a `u8` into the digest.
    pub fn add_u8(&mut self, value: u8) -> &mut Self {
        self.write_tagged(TAG_U8, &[value]);
        self
    }

    /// Mixes a `bool` into the digest (distinct from `u8` 0/1).
    pub fn add_bool(&mut self, value: bool) -> &mut Self {
        self.write_tagged(TAG_BOOL, &[u8::from(value)]);
        self
    }

    /// Returns the final 64-bit digest.
    pub fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_starts_where_new_starts() {
        assert_eq!(StateHash::default(), StateHash::new());
    }

    #[test]
    fn field_widths_are_domain_separated() {
        // These pairs used to be bit-identical: 1 as u8/u32, and -1 as
        // i32/i64/u64 all collapsed to the same XORed u64.
        assert_ne!(
            StateHash::new().add_u8(1).finish(),
            StateHash::new().add_u32(1).finish()
        );
        assert_ne!(
            StateHash::new().add_i32(-1).finish(),
            StateHash::new().add_i64(-1).finish()
        );
        assert_ne!(
            StateHash::new().add_i64(-1).finish(),
            StateHash::new().add_u64(u64::MAX).finish()
        );
        assert_ne!(
            StateHash::new().add_bool(true).finish(),
            StateHash::new().add_u8(1).finish()
        );
        // A u128 is not two u64 fields.
        assert_ne!(
            StateHash::new().add_u128(1).finish(),
            StateHash::new().add_u64(1).add_u64(0).finish()
        );
    }

    #[test]
    fn identical_sequences_agree_and_order_matters() {
        let build = || {
            let mut hash = StateHash::new();
            hash.add_u64(7).add_i32(-3).add_u8(9).add_bool(true);
            hash.finish()
        };
        assert_eq!(build(), build());

        let mut swapped = StateHash::new();
        swapped.add_i32(-3).add_u64(7).add_u8(9).add_bool(true);
        assert_ne!(build(), swapped.finish());
    }

    #[test]
    fn golden_vector_is_stable() {
        // Pins the exact byte-wise FNV-1a + type-tag encoding. If this value
        // changes, every recorded replay checksum and save fingerprint from
        // older builds stops matching: treat it as a format change.
        let mut hash = StateHash::new();
        hash.add_u64(0x0123_4567_89ab_cdef);
        hash.add_u32(0xdead_beef);
        hash.add_i32(-7);
        hash.add_u8(0x5a);
        hash.add_bool(true);
        hash.add_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        assert_eq!(hash.finish(), 0xb2f4_b3d0_d741_d16a);
    }
}
