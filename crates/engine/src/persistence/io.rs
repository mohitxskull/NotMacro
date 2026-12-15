//! Crash-safe writes for persistence containers.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::error::PersistenceIoError;

/// Distinguishes temporary files created by concurrent writes in one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path`, replacing it atomically.
///
/// The data goes to a uniquely named temporary file in the destination's
/// directory, is flushed to disk, and only then renamed over `path`. A crash
/// or error therefore leaves either the old file or the new one, never a
/// truncated mixture. The temporary file is removed if anything fails.
pub fn write_atomic(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), PersistenceIoError> {
    let path = path.as_ref();
    let file_name = path
        .file_name()
        .ok_or_else(|| PersistenceIoError::InvalidPath {
            path: path.to_path_buf(),
        })?;
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let suffix = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp: PathBuf = directory.join(format!(
        ".{}.{}.{suffix}.tmp",
        file_name.to_string_lossy(),
        std::process::id()
    ));

    let result = write_and_replace(&temp, path, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Writes `bytes` to `temp`, syncs it and renames it over `path`.
fn write_and_replace(temp: &Path, path: &Path, bytes: &[u8]) -> Result<(), PersistenceIoError> {
    let mut file = File::create(temp).map_err(|source| PersistenceIoError::Write {
        path: temp.to_path_buf(),
        source,
    })?;
    file.write_all(bytes)
        .map_err(|source| PersistenceIoError::Write {
            path: temp.to_path_buf(),
            source,
        })?;
    file.sync_all().map_err(|source| PersistenceIoError::Sync {
        path: temp.to_path_buf(),
        source,
    })?;
    drop(file);
    fs::rename(temp, path).map_err(|source| PersistenceIoError::Rename {
        path: path.to_path_buf(),
        source,
    })
}
