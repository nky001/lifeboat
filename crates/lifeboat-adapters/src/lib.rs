//! Application adapters.
//!
//! An adapter is data, not code: a TOML manifest that identifies an application,
//! contributes checks, and records requirements its vendor documents. It cannot
//! execute anything, which keeps third-party adapters safe to load.

mod manifest;
mod registry;
mod resolve;

pub use manifest::{Manifest, Maturity, PostgresMinimum, RequiredEnv, UpgradePath};
pub use registry::Registry;
pub use resolve::{AdapterMatch, Resolution, resolve};

/// An adapter that cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The manifest could not be read.
    #[error("cannot read adapter manifest {path}: {source}")]
    Read {
        /// Path.
        path: String,
        /// Cause.
        source: std::io::Error,
    },
    /// The manifest is invalid.
    #[error("invalid adapter manifest {origin}: {reason}")]
    Invalid {
        /// Where it came from.
        origin: String,
        /// Why it is invalid.
        reason: String,
    },
    /// An adapter was requested that does not exist.
    #[error("unknown adapter {0:?}; run `lifeboat adapters list`")]
    Unknown(String),
}
