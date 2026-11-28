//! Requests to create resources.
//!
//! [`ContainerSpec`] deliberately has no field for published ports, privileged
//! mode, host namespaces, devices or host bind mounts. A rehearsal workload
//! cannot be granted them by mistake because there is no way to express it.

use std::collections::BTreeMap;

use crate::deployment::HealthcheckSpec;
use crate::secret::Secret;

/// A named volume mounted into a container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VolumeMount {
    /// Volume name.
    pub volume: String,
    /// Path inside the container.
    pub target: String,
    /// Read-only mount.
    pub read_only: bool,
    /// Mount only this entry of the volume (used for single-file mounts).
    pub subpath: Option<String>,
    /// Let the engine populate an *empty* volume from the image, as on a first
    /// production start. Never set for cloned data.
    pub seed_from_image: bool,
}

/// A host path mounted read-only, used solely by the capture helper to copy
/// production bind-mount data. Workload containers must leave this empty; the
/// engine enforces it and the helper has no network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSource {
    /// Host path.
    pub host_path: String,
    /// Path inside the helper.
    pub target: String,
}

/// A container to create.
#[derive(Debug, Clone, Default)]
pub struct ContainerSpec {
    /// Container name.
    pub name: String,
    /// Image ID or digest reference.
    pub image: String,
    /// Environment.
    pub env: Vec<(String, Secret)>,
    /// Command override.
    pub command: Option<Vec<String>>,
    /// Entrypoint override.
    pub entrypoint: Option<Vec<String>>,
    /// User override.
    pub user: Option<String>,
    /// Working directory override.
    pub working_dir: Option<String>,
    /// Health check override.
    pub healthcheck: Option<HealthcheckSpec>,
    /// Ownership labels.
    pub labels: BTreeMap<String, String>,
    /// Named volume mounts.
    pub volumes: Vec<VolumeMount>,
    /// Read-only host sources for capture helpers only.
    pub capture_sources: Vec<CaptureSource>,
    /// Tmpfs targets.
    pub tmpfs: Vec<String>,
    /// Network to join; `None` means no networking at all.
    pub network: Option<String>,
    /// DNS aliases on that network.
    pub aliases: Vec<String>,
    /// Memory limit in bytes.
    pub memory_bytes: u64,
    /// CPU limit in billionths of a CPU.
    pub nano_cpus: u64,
    /// Process limit.
    pub pids_limit: i64,
    /// Capabilities to add after dropping.
    pub cap_add: Vec<String>,
    /// Capabilities to drop.
    pub cap_drop: Vec<String>,
    /// Read-only root filesystem.
    pub read_only_rootfs: bool,
    /// Restart attempts on failure; zero disables restarts.
    pub restart_max_retries: u32,
    /// Shared memory size in bytes.
    pub shm_size: Option<i64>,
}

/// A volume to create.
#[derive(Debug, Clone)]
pub struct VolumeSpec {
    /// Volume name.
    pub name: String,
    /// Ownership labels.
    pub labels: BTreeMap<String, String>,
}

/// A network to create. Every Lifeboat network is internal with an isolated
/// gateway; there is no option to create any other kind.
#[derive(Debug, Clone)]
pub struct NetworkSpec {
    /// Network name.
    pub name: String,
    /// Ownership labels.
    pub labels: BTreeMap<String, String>,
}
