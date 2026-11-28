//! Advisory file locks.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

use crate::{JournalError, JournalResult};

/// An exclusive lock held until dropped or until the process exits.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Takes the lock without blocking.
    pub(crate) fn try_acquire(path: &Path, what: &str) -> JournalResult<Self> {
        let io = |source| JournalError::Io {
            path: path.to_owned(),
            source,
        };
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(JournalError::Locked {
                what: what.to_owned(),
            }),
            Err(TryLockError::Error(source)) => Err(io(source)),
        }
    }
}
