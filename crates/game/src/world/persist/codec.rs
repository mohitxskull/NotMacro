//! Small little-endian codec shared by the snapshot sections.

use notmacro_engine::persistence::PersistenceError;

pub(super) fn u32_len(len: usize) -> u32 {
    u32::try_from(len).expect("snapshot section exceeds the 4 GiB limit")
}

pub(super) fn put_u8(out: &mut Vec<u8>, value: u8) {
    out.push(value);
}

pub(super) fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, u32_len(bytes.len()));
    out.extend_from_slice(bytes);
}

/// Bounds-checked little-endian reader for snapshot payloads.
pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub(super) fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(PersistenceError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PersistenceError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    pub(super) fn magic(&mut self, expected: [u8; 4]) -> Result<(), PersistenceError> {
        let found: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        if found != expected {
            return Err(PersistenceError::BadMagic { expected, found });
        }
        Ok(())
    }

    pub(super) fn u8(&mut self) -> Result<u8, PersistenceError> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn u16(&mut self) -> Result<u16, PersistenceError> {
        let bytes: [u8; 2] = self
            .take(2)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u16::from_le_bytes(bytes))
    }

    pub(super) fn u32(&mut self) -> Result<u32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    pub(super) fn i32(&mut self) -> Result<i32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(i32::from_le_bytes(bytes))
    }

    pub(super) fn u64(&mut self) -> Result<u64, PersistenceError> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u64::from_le_bytes(bytes))
    }

    pub(super) fn bytes(&mut self) -> Result<&'a [u8], PersistenceError> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    pub(super) fn finish(self) -> Result<(), PersistenceError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(PersistenceError::TrailingBytes)
        }
    }
}
