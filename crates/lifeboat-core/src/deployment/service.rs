//! Service-level model.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::image::ImageRef;
use crate::secret::Secret;

/// What a service is for, as far as Lifeboat needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceRole {
    /// A PostgreSQL server: captured logically, never by copying its data files.
    Postgres,
    /// A database engine Lifeboat cannot capture consistently yet.
    UnsupportedDatabase,
    /// Anything else.
    #[default]
    Application,
}

/// One environment variable. The value is always treated as sensitive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvVar {
    /// Variable name.
    pub name: String,
    /// Variable value.
    pub value: Secret,
}

/// Kind and origin of a mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountKind {
    /// A named volume; the string is the engine volume name.
    Volume(String),
    /// A volume with no name, created per container.
    AnonymousVolume,
    /// A host path bind mount.
    Bind(String),
    /// An in-memory filesystem.
    Tmpfs,
    /// A mount type Lifeboat does not understand.
    Other(String),
}

/// A mount as seen by one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Origin.
    pub kind: MountKind,
    /// Absolute path inside the container.
    pub target: String,
    /// Mounted read-only in production.
    pub read_only: bool,
}

/// When a dependency counts as satisfied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DependencyCondition {
    /// The container has started.
    #[default]
    Started,
    /// The container reports healthy.
    Healthy,
    /// The container exited with status zero.
    CompletedSuccessfully,
}

/// An edge of the dependency graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// Service depended on.
    pub service: String,
    /// Readiness condition.
    pub condition: DependencyCondition,
}

/// A container health check. Durations are in nanoseconds, as in the Engine API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HealthcheckSpec {
    /// Test command in Engine form (`["CMD-SHELL", "..."]`).
    pub test: Vec<String>,
    /// Time between probes.
    pub interval_ns: Option<i64>,
    /// Probe timeout.
    pub timeout_ns: Option<i64>,
    /// Grace period before failures count.
    pub start_period_ns: Option<i64>,
    /// Failures before unhealthy.
    pub retries: Option<i64>,
    /// `disable: true` in Compose.
    pub disabled: bool,
}

/// A port published on the host. Never reproduced in rehearsals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedPort {
    /// Host port or range, when fixed.
    pub published: Option<String>,
    /// Container port.
    pub target: u16,
}

/// The production container currently running a service, as inspected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningContainer {
    /// Container ID.
    pub id: String,
    /// ID of the image the container was created from. This, not the Compose tag,
    /// is what "current version" means: a tag may have moved since.
    pub image_id: String,
    /// True when the container is running.
    pub running: bool,
}

/// A service and everything about it that can affect a rehearsal.
#[derive(Debug, Clone, Default)]
pub struct Service {
    /// Compose service name.
    pub name: String,
    /// Configured image. `None` for build-only services.
    pub image: Option<ImageRef>,
    /// Whether the service declares a build section.
    pub has_build: bool,
    /// Role, derived from the image or declared in configuration.
    pub role: ServiceRole,
    /// Resolved environment.
    pub environment: Vec<EnvVar>,
    /// Command override.
    pub command: Option<Vec<String>>,
    /// Entrypoint override.
    pub entrypoint: Option<Vec<String>>,
    /// User override.
    pub user: Option<String>,
    /// Working directory override.
    pub working_dir: Option<String>,
    /// Mounts.
    pub mounts: Vec<Mount>,
    /// Targets of the mounts that come from `secrets` and `configs` rather
    /// than from `volumes`.
    pub injected_mounts: BTreeSet<String>,
    /// Dependency edges.
    pub depends_on: Vec<Dependency>,
    /// Health check override.
    pub healthcheck: Option<HealthcheckSpec>,
    /// Published ports.
    pub ports: Vec<PublishedPort>,
    /// `privileged: true`.
    pub privileged: bool,
    /// Added capabilities.
    pub cap_add: Vec<String>,
    /// Host devices, including GPU reservations.
    pub devices: Vec<String>,
    /// `network_mode`.
    pub network_mode: Option<String>,
    /// `pid` namespace mode.
    pub pid_mode: Option<String>,
    /// `ipc` namespace mode.
    pub ipc_mode: Option<String>,
    /// `userns_mode`.
    pub userns_mode: Option<String>,
    /// `uts` mode.
    pub uts_mode: Option<String>,
    /// Security options.
    pub security_opt: Vec<String>,
    /// Extra `/etc/hosts` entries.
    pub extra_hosts: Vec<String>,
    /// Kernel parameters.
    pub sysctls: Vec<String>,
    /// Containers whose volumes are inherited.
    pub volumes_from: Vec<String>,
    /// Custom OCI runtime.
    pub runtime: Option<String>,
    /// Custom parent cgroup.
    pub cgroup_parent: Option<String>,
    /// Shared memory size in bytes.
    pub shm_size: Option<i64>,
    /// Extra tmpfs mounts declared with the `tmpfs` key.
    pub tmpfs: Vec<String>,
    /// Other names peers use for this service: network aliases, `container_name`
    /// and `hostname`.
    pub aliases: Vec<String>,
    /// The production container, when one exists.
    pub running: Option<RunningContainer>,
}

impl Service {
    /// Looks up an environment value by name.
    pub fn env(&self, name: &str) -> Option<&str> {
        self.environment
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.value.expose())
    }
}
