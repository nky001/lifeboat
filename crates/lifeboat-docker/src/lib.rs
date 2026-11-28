//! Docker Engine adapter for the [`ContainerRuntime`] port.
//!
//! This crate translates; it makes no policy decisions. Safety rules live in
//! `lifeboat-core` and ownership enforcement in `lifeboat-engine`.

mod convert;
mod error;
mod exec;
mod runtime;

use bollard::Docker;
use lifeboat_core::runtime::{RuntimeError, RuntimeResult};

pub use convert::GATEWAY_ISOLATED_OPTIONS;

/// A connection to a Docker Engine.
#[derive(Debug, Clone)]
pub struct DockerRuntime {
    pub(crate) docker: Docker,
}

impl DockerRuntime {
    /// Connects using `DOCKER_HOST` or the platform default socket and
    /// negotiates the API version.
    pub async fn connect() -> RuntimeResult<Self> {
        let docker = Docker::connect_with_defaults()
            .map_err(|e| RuntimeError::Unavailable(e.to_string()))?
            .negotiate_version()
            .await
            .map_err(|e| RuntimeError::Unavailable(e.to_string()))?;
        Ok(Self { docker })
    }
}

#[cfg(doc)]
use lifeboat_core::runtime::ContainerRuntime;
