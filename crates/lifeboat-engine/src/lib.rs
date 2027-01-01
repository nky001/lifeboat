//! Rehearsal orchestration.
//!
//! ```text
//! plan ─▶ capture ─▶ isolate ─▶ baseline ─▶ candidate ─▶ compare ─▶ report ─▶ clean
//! ```
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`plan`] | Read-only preflight: what would run, and may it? |
//! | [`consistency`] | Classifying how trustworthy a capture is |
//! | [`provision`] | The only path that creates or deletes resources |
//! | `snapshot` | Capturing the production baseline |
//! | `isolation` | Building and *verifying* rehearsal networks |
//! | `rehearsal` | Starting one environment |
//! | `rollback` | Rehearsing a return to the previous versions |
//! | `collect` | Gathering evidence from it |
//! | `upgrade` | Moving a database by export and restore, and the script for it |
//! | [`orchestrator`] | Durable, cancellable execution of a run |
//!
//! The engine depends only on the [`lifeboat_core::runtime::ContainerRuntime`]
//! port.

mod collect;
pub mod consistency;
mod isolation;
pub mod orchestrator;
pub mod plan;
mod production;
pub mod provision;
mod rehearsal;
mod rollback;
mod snapshot;
mod upgrade;

pub use orchestrator::{Engine, Progress, SilentProgress};
pub use plan::{Plan, build_plan};
pub use upgrade::UpgradePlan;
pub use upgrade::runbook::{COMPOSE_FILE, SCRIPT_FILE};

use lifeboat_core::runtime::RuntimeError;
use lifeboat_journal::JournalError;

/// Why a run could not proceed.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// A safety or fidelity requirement cannot be met.
    #[error("blocked: {0}")]
    Blocked(String),
    /// The user cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The container engine failed.
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    /// The journal failed.
    #[error(transparent)]
    Journal(#[from] JournalError),
    /// Adapter loading or resolution failed.
    #[error(transparent)]
    Adapter(#[from] lifeboat_adapters::AdapterError),
    /// Local file I/O failed.
    #[error("I/O error at {path}: {message}")]
    Io {
        /// Path.
        path: String,
        /// Cause.
        message: String,
    },
}

impl EngineError {
    pub(crate) fn io(path: &std::path::Path, error: impl std::fmt::Display) -> Self {
        Self::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        }
    }
}

/// Convenience alias.
pub type EngineResult<T> = Result<T, EngineError>;

#[cfg(test)]
mod testing;
