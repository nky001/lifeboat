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
        let unavailable =
            |e: bollard::errors::Error| RuntimeError::Unavailable(why_unreachable(&e));
        let docker = Docker::connect_with_defaults()
            .map_err(unavailable)?
            .negotiate_version()
            .await
            .map_err(unavailable)?;
        Ok(Self { docker })
    }
}

/// Says why the engine could not be reached, and what to do about it. The
/// engine library only says that connecting failed; the reason is further down.
fn why_unreachable(error: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = Some(error);
    let mut text = error.to_string();
    while let Some(current) = cause {
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind;
            return match io.kind() {
                ErrorKind::PermissionDenied => "permission denied on the Docker socket. This \
                     user may not use Docker: add it to the docker group (which grants \
                     root-equivalent access) and log in again, or run Lifeboat with sudo"
                    .into(),
                ErrorKind::NotFound => "there is no Docker socket. Is Docker installed and \
                     running? Check DOCKER_HOST if the engine is elsewhere"
                    .into(),
                ErrorKind::ConnectionRefused => "the Docker daemon is not running. Start it, \
                     or check DOCKER_HOST"
                    .into(),
                _ => format!("{text}: {io}"),
            };
        }
        cause = current.source();
        if let Some(next) = cause.filter(|c| c.downcast_ref::<std::io::Error>().is_none()) {
            text = format!("{text}: {next}");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::why_unreachable;

    /// An error that wraps another, as the HTTP client wraps the socket error.
    #[derive(Debug, thiserror::Error)]
    #[error("client error (Connect)")]
    struct Wrapped(#[source] io::Error);

    fn explain(kind: io::ErrorKind) -> String {
        why_unreachable(&Wrapped(io::Error::from(kind)))
    }

    #[test]
    fn an_unreachable_engine_is_explained() {
        let denied = explain(io::ErrorKind::PermissionDenied);
        assert!(denied.contains("permission denied"), "{denied}");
        assert!(denied.contains("docker group"), "{denied}");
        let missing = explain(io::ErrorKind::NotFound);
        assert!(missing.contains("no Docker socket"), "{missing}");
        let refused = explain(io::ErrorKind::ConnectionRefused);
        assert!(refused.contains("not running"), "{refused}");
        assert_eq!(
            explain(io::ErrorKind::TimedOut),
            "client error (Connect): timed out"
        );
    }
}

#[cfg(doc)]
use lifeboat_core::runtime::ContainerRuntime;
