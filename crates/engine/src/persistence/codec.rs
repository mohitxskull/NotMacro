//! Minimal little-endian codec shared by every persistence container.
//!
//! A container is a magic number, a format version and a sequence of
//! length-prefixed sections. Integers are little-endian and lengths are `u32`
//! byte counts, so a file written on one machine decodes identically on any
//! other.

use super::PersistenceError;

/// Current version of every on-disk format in this module.
///
/// Decoders reject anything else with [`PersistenceError::UnsupportedVersion`],
/// so a future format can be introduced without silently misreading old files.
pub(crate) const FORMAT_VERSION: u16 = 1;

pub(crate) fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn put_u128(out: &mut Vec<u8>, value: u128) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Appends a magic number.
pub(crate) fn put_magic(out: &mut Vec<u8>, magic: [u8; 4]) {
    out.extend_from_slice(&magic);
}

/// Appends a length-prefixed byte section.
pub(crate) fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).expect("persistence section exceeds the 4 GiB limit");
    put_u32(out, len);
    out.extend_from_slice(bytes);
}

/// Cursor over a byte slice with the read side of the codec.
///
/// Every read is bounds-checked and reports [`PersistenceError::Truncated`]
/// instead of panicking on malformed input.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    pub(crate) fn read_magic(&mut self, expected: [u8; 4]) -> Result<(), PersistenceError> {
        let found: [u8; 4] = self
            .read_exact(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        if found != expected {
            return Err(PersistenceError::BadMagic { expected, found });
        }
        Ok(())
    }

    pub(crate) fn read_u16(&mut self) -> Result<u16, PersistenceError> {
        let bytes: [u8; 2] = self
            .read_exact(2)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u16::from_le_bytes(bytes))
    }

    pub(crate) fn read_u32(&mut self) -> Result<u32, PersistenceError> {
        let bytes: [u8; 4] = self
            .read_exact(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    pub(crate) fn read_u64(&mut self) -> Result<u64, PersistenceError> {
        let bytes: [u8; 8] = self
            .read_exact(8)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u64::from_le_bytes(bytes))
    }

    pub(crate) fn read_u128(&mut self) -> Result<u128, PersistenceError> {
        let bytes: [u8; 16] = self
            .read_exact(16)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u128::from_le_bytes(bytes))
    }

    /// Reads one length-prefixed byte section.
    pub(crate) fn read_bytes(&mut self) -> Result<&'a [u8], PersistenceError> {
        let len = self.read_u32()? as usize;
        self.read_exact(len)
    }

    pub(crate) fn read_exact(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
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
}
