//! Deployment discovery.
//!
//! Compose semantics (interpolation, overrides, `extends`, env files) are
//! resolved by the official `docker compose config` command rather than
//! re-implemented here. This crate converts that resolved model into
//! [`lifeboat_core::deployment::Deployment`] and matches it against the running
//! production containers, which it only ever reads.

mod compose;
mod detect;
mod duration;
mod parse;
mod running;

pub use compose::{ComposeCli, ComposeSource};
pub use detect::{Detection, detect_project};
pub use parse::parse_compose_config;
pub use running::attach_running;

/// Why discovery failed.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// No Compose file was given or found.
    #[error("no Compose file found in {0}; pass --compose <file>")]
    NoComposeFile(String),
    /// The `docker compose` command could not be run.
    #[error("cannot run `docker compose`: {0}")]
    ComposeUnavailable(String),
    /// Compose rejected the configuration.
    #[error("`docker compose config` rejected the project:\n{0}")]
    ComposeRejected(String),
    /// The resolved model had an unexpected shape.
    #[error("unexpected `docker compose config` output: {0}")]
    UnexpectedModel(String),
    /// The runtime could not be queried.
    #[error(transparent)]
    Runtime(#[from] lifeboat_core::runtime::RuntimeError),
}
