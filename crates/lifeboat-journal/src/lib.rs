//! Durable execution journal.
//!
//! Two guarantees make recovery safe:
//!
//! 1. **Write-ahead resource records.** A resource name is committed as
//!    `intended` before the engine is asked to create it, so a crash at any
//!    instant cannot leave a resource the journal does not know about.
//! 2. **OS-held locks.** Liveness is an advisory file lock, which the kernel
//!    releases when the process dies. There are no PID files to go stale.

mod lock;
mod schema;
mod store;

pub use lock::FileLock;
pub use store::{EventRecord, Journal, ResourceRecord, ResourceStatus, RunRecord};

use lifeboat_core::lifecycle::IllegalTransition;

/// A journal failure.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    /// SQLite failed.
    #[error("journal database error: {0}")]
    Database(#[from] rusqlite::Error),
    /// A state directory or lock file operation failed.
    #[error("journal I/O error at {path}: {source}")]
    Io {
        /// Path concerned.
        path: std::path::PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// The directory belongs to something else.
    #[error(
        "{} is not empty and is not a Lifeboat state directory; nothing in it was changed",
        .0.display()
    )]
    NotAStateDirectory(std::path::PathBuf),
    /// The directory, or the link to it, belongs to another user.
    #[error(
        "{} belongs to another user, who could read or change copies of production data \
         kept there; nothing in it was changed",
        .0.display()
    )]
    ForeignStateDirectory(std::path::PathBuf),
    /// No such run.
    #[error("run {0} does not exist")]
    UnknownRun(String),
    /// The state machine refused a transition.
    #[error(transparent)]
    Transition(#[from] IllegalTransition),
    /// Stored data cannot be interpreted.
    #[error("journal is corrupt or from a newer version: {0}")]
    Corrupt(String),
    /// Another process holds the lock.
    #[error("{what} is in use by another lifeboat process")]
    Locked {
        /// What is locked.
        what: String,
    },
}

/// Convenience alias.
pub type JournalResult<T> = Result<T, JournalError>;
