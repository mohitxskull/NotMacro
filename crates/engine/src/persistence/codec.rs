//! Minimal little-endian codec shared by every persistence container.
//!
//! A container is a magic number, a format version and a sequence of
//! length-prefixed sections. Integers are little-endian and lengths are `u32`
//! byte counts, so a file written on one machine decodes identically on any
//! other.
//!
//! [`ByteWriter`] is the single write side and [`ByteReader`] the single read
//! side for the engine and every game built on it.

use super::PersistenceError;

/// Lookup table for the IEEE CRC-32, generated at compile time.
const CRC32_TABLE: [u32; 256] = crc32_table();

/// Builds the CRC-32 lookup table (reflected polynomial `0xEDB8_8320`).
const fn crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

/// Computes the CRC-32 (IEEE 802.3) checksum of `bytes`.
///
/// Every persistence container stores this checksum over its own bytes as the
/// last four bytes of the file, so a save or replay corrupted in storage is
/// rejected before any of its fields are decoded.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc = CRC32_TABLE[((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Appends the checksum of everything written so far to `out`.
pub(crate) fn append_checksum(out: &mut Vec<u8>) {
    let checksum = crc32(out);
    out.extend_from_slice(&checksum.to_le_bytes());
}

/// Splits the trailing checksum off a container without verifying it.
///
/// Callers check their magic first (so a wrong-format file reports
/// [`PersistenceError::BadMagic`]) and then call [`verify_checksum`].
pub(crate) fn split_tail(bytes: &[u8]) -> Result<(&[u8], u32), PersistenceError> {
    let split = bytes
        .len()
        .checked_sub(4)
        .ok_or(PersistenceError::Truncated)?;
    let (body, tail) = bytes.split_at(split);
    let stored = u32::from_le_bytes(tail.try_into().map_err(|_| PersistenceError::Truncated)?);
    Ok((body, stored))
}

/// Verifies a checksum previously read with [`split_tail`].
pub(crate) fn verify_checksum(body: &[u8], stored: u32) -> Result<(), PersistenceError> {
    let computed = crc32(body);
    if computed != stored {
        return Err(PersistenceError::ChecksumMismatch {
            expected: computed,
            found: stored,
        });
    }
    Ok(())
}

/// Appends little-endian scalars and length-prefixed sections to a buffer.
pub struct ByteWriter<'a> {
    out: &'a mut Vec<u8>,
}

impl<'a> ByteWriter<'a> {
    /// Wraps an existing buffer; appended bytes preserve its current contents.
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out }
    }

    /// Appends one byte.
    pub fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    /// Appends a little-endian `u16`.
    pub fn u16(&mut self, value: u16) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `u32`.
    pub fn u32(&mut self, value: u32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `i32`.
    pub fn i32(&mut self, value: i32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `u64`.
    pub fn u64(&mut self, value: u64) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `u128`.
    pub fn u128(&mut self, value: u128) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a magic number.
    pub fn magic(&mut self, magic: [u8; 4]) {
        self.out.extend_from_slice(&magic);
    }

    /// Appends raw bytes with no length prefix.
    pub fn raw(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    /// Appends a `u32` length for a collection or byte slice.
    ///
    /// Fails with [`PersistenceError::EncodeOverflow`] instead of panicking when
    /// the value does not fit in the on-disk 32-bit field.
    pub fn len_u32(&mut self, len: usize) -> Result<(), PersistenceError> {
        let len = u32::try_from(len).map_err(|_| PersistenceError::EncodeOverflow)?;
        self.u32(len);
        Ok(())
    }

    /// Appends a length-prefixed byte section.
    pub fn bytes(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        self.len_u32(bytes.len())?;
        self.raw(bytes);
        Ok(())
    }
}

/// Cursor over a byte slice with the read side of the codec.
///
/// Every read is bounds-checked and reports [`PersistenceError::Truncated`]
/// instead of panicking on malformed input.
pub struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    /// Starts reading at the beginning of `bytes`.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    /// Bytes left to read.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    /// Whether every byte has been consumed.
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// Reads a magic number, rejecting a mismatch.
    pub fn magic(&mut self, expected: [u8; 4]) -> Result<(), PersistenceError> {
        let found: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        if found != expected {
            return Err(PersistenceError::BadMagic { expected, found });
        }
        Ok(())
    }

    /// Reads one byte.
    pub fn u8(&mut self) -> Result<u8, PersistenceError> {
        Ok(self.take(1)?[0])
    }

    /// Reads a little-endian `u16`.
    pub fn u16(&mut self) -> Result<u16, PersistenceError> {
        let bytes: [u8; 2] = self
            .take(2)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u16::from_le_bytes(bytes))
    }

    /// Reads a little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    /// Reads a little-endian `i32`.
    pub fn i32(&mut self) -> Result<i32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(i32::from_le_bytes(bytes))
    }

    /// Reads a little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, PersistenceError> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u64::from_le_bytes(bytes))
    }

    /// Reads a little-endian `u128`.
    pub fn u128(&mut self) -> Result<u128, PersistenceError> {
        let bytes: [u8; 16] = self
            .take(16)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u128::from_le_bytes(bytes))
    }

    /// Reads one length-prefixed byte section.
    pub fn bytes(&mut self) -> Result<&'a [u8], PersistenceError> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    /// Reads exactly `len` raw bytes.
    pub fn take(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(PersistenceError::Truncated)?;
        if end > self.bytes.len() {
            return Err(PersistenceError::Truncated);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Rejects trailing bytes once the expected fields have been read.
    pub fn finish(self) -> Result<(), PersistenceError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(PersistenceError::TrailingBytes)
        }
    }
}
