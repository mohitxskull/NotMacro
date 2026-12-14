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

/// Current version of every on-disk format in this module.
///
/// Decoders reject anything else with [`PersistenceError::UnsupportedVersion`],
/// so a future format can be introduced without silently misreading old files.
pub(crate) const FORMAT_VERSION: u16 = 1;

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
