//! Normalized model of a discovered deployment.
//!
//! Discovery produces this model; policy, planning and rehearsal consume it. No
//! consumer needs to understand Compose syntax.

mod graph;
mod service;

pub use graph::{DependencyCycle, startup_order};
pub use service::{
    Dependency, DependencyCondition, EnvVar, HealthcheckSpec, Mount, MountKind, PublishedPort,
    RunningContainer, Service, ServiceRole,
};

use std::collections::BTreeMap;

use crate::secret::Redactor;

/// A named volume declared by the deployment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VolumeDecl {
    /// Name as the engine knows it (project prefix already applied).
    pub engine_name: String,
    /// Declared `external: true`.
    pub external: bool,
    /// Volume driver, `local` when unspecified.
    pub driver: String,
    /// Driver options. Non-empty options can point a "local" volume at NFS or at
    /// an arbitrary host path.
    pub driver_opts: BTreeMap<String, String>,
}

/// A discovered deployment.
#[derive(Debug, Clone, Default)]
pub struct Deployment {
    /// Compose project name.
    pub project: String,
    /// Compose files used to resolve the model.
    pub compose_files: Vec<String>,
    /// Services keyed by name.
    pub services: BTreeMap<String, Service>,
    /// Named volumes keyed by their Compose name.
    pub volumes: BTreeMap<String, VolumeDecl>,
    /// Compose keys Lifeboat does not interpret, as `service.key`. Unknown
    /// configuration is surfaced to the user, never silently ignored.
    pub unrecognized: Vec<String>,
}

impl Deployment {
    /// A redactor seeded with every sensitive environment value in the model.
    pub fn redactor(&self) -> Redactor {
        Redactor::from_env(
            self.services
                .values()
                .flat_map(|s| s.environment.iter())
                .map(|e| (e.name.as_str(), e.value.expose())),
        )
    }

    /// Services whose role is [`ServiceRole::Postgres`].
    pub fn postgres_services(&self) -> impl Iterator<Item = &Service> {
        self.services
            .values()
            .filter(|s| s.role == ServiceRole::Postgres)
    }
}
