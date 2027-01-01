//! Values returned by a container runtime.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// Facts about the container engine.
#[derive(Debug, Clone, Default)]
pub struct EngineInfo {
    /// Engine version string.
    pub version: String,
    /// Operating system of the engine (`linux`).
    pub os: String,
    /// Architecture in OCI form (`amd64`, `arm64`).
    pub architecture: String,
    /// Logical CPUs.
    pub cpus: u64,
    /// Total memory in bytes.
    pub memory_bytes: u64,
    /// Engine data directory.
    pub data_root: String,
    /// Security options reported by the engine.
    pub security_options: Vec<String>,
}

/// A container belonging to a Compose project.
#[derive(Debug, Clone)]
pub struct ProjectContainer {
    /// Container ID.
    pub id: String,
    /// Compose service name.
    pub service: String,
    /// Image ID the container runs.
    pub image_id: String,
    /// True when running.
    pub running: bool,
}

/// A Compose project that has containers on the engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposeProject {
    /// Project name.
    pub name: String,
    /// Compose files it was started from, as Compose recorded them.
    pub config_files: Vec<String>,
    /// Number of running containers.
    pub running: usize,
}

/// Local image metadata.
#[derive(Debug, Clone, Default)]
pub struct ImageInfo {
    /// Content-addressed image ID (`sha256:...`).
    pub id: String,
    /// Registry digests, if the image came from a registry.
    pub repo_digests: Vec<String>,
    /// OS.
    pub os: String,
    /// Architecture in OCI form.
    pub architecture: String,
    /// Size on disk.
    pub size_bytes: u64,
    /// `PG_MAJOR` of the official PostgreSQL images and those built on them.
    pub postgres_major: Option<u64>,
}

/// Volume metadata.
#[derive(Debug, Clone, Default)]
pub struct VolumeInfo {
    /// Volume name.
    pub name: String,
    /// Driver.
    pub driver: String,
    /// Driver options.
    pub options: BTreeMap<String, String>,
    /// Labels.
    pub labels: BTreeMap<String, String>,
}

/// Network metadata, with exactly what isolation verification needs.
#[derive(Debug, Clone, Default)]
pub struct NetworkInfo {
    /// Network ID.
    pub id: String,
    /// `internal` flag.
    pub internal: bool,
    /// Whether IPv6 is enabled.
    pub ipv6: bool,
    /// Gateway addresses assigned to the bridge.
    pub gateways: Vec<String>,
    /// Driver options.
    pub options: BTreeMap<String, String>,
    /// Labels.
    pub labels: BTreeMap<String, String>,
}

/// Lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContainerStatus {
    /// Created, never started.
    #[default]
    Created,
    /// Running.
    Running,
    /// Between restart attempts.
    Restarting,
    /// Exited.
    Exited,
    /// Paused, dead, removing or unknown.
    Other,
}

/// Health check state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthState {
    /// Still within the start period or not yet probed.
    Starting,
    /// Passing.
    Healthy,
    /// Failing.
    Unhealthy,
}

/// Runtime state of a container.
#[derive(Debug, Clone, Default)]
pub struct ContainerState {
    /// Status.
    pub status: ContainerStatus,
    /// Health, when a health check is defined.
    pub health: Option<HealthState>,
    /// Exit code of the last run.
    pub exit_code: i64,
    /// Number of automatic restarts.
    pub restart_count: u64,
    /// Killed by the OOM killer.
    pub oom_killed: bool,
    /// Labels.
    pub labels: BTreeMap<String, String>,
}

/// Where the standard input of an exec comes from.
#[derive(Debug, Clone, Default)]
pub enum ExecInput {
    /// No input.
    #[default]
    None,
    /// In-memory bytes. Preferred for secrets, which must not appear in argv.
    Bytes(Vec<u8>),
    /// Streamed from a local file.
    File(PathBuf),
}

/// A command to run inside a container. Arguments are passed as a vector; no
/// shell is involved unless the caller names one.
#[derive(Debug, Clone)]
pub struct ExecRequest {
    /// Program and arguments.
    pub command: Vec<String>,
    /// Extra environment variables, as `NAME=value`. Never for credentials.
    pub env: Vec<String>,
    /// User to run as.
    pub user: Option<String>,
    /// Standard input.
    pub stdin: ExecInput,
    /// When set, stdout is streamed to this new, owner-only file.
    pub stdout_file: Option<PathBuf>,
    /// Maximum bytes of stdout and of stderr kept in memory.
    pub capture_limit: usize,
    /// Wall-clock limit.
    pub timeout: Duration,
}

impl ExecRequest {
    /// A request with conservative defaults.
    pub fn new<I, S>(command: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            command: command.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            user: None,
            stdin: ExecInput::None,
            stdout_file: None,
            capture_limit: 4 * 1024 * 1024,
            timeout: Duration::from_secs(60),
        }
    }
}

/// Result of an exec.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    /// Exit status.
    pub exit_code: i64,
    /// Captured stdout, empty when streamed to a file.
    pub stdout: Vec<u8>,
    /// Captured stderr.
    pub stderr: Vec<u8>,
    /// True when a captured stream hit the limit.
    pub truncated: bool,
}

impl ExecOutput {
    /// Stdout as lossy UTF-8.
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Stderr as lossy UTF-8.
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Kind of a managed resource. Ordering is the safe deletion order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResourceKind {
    /// A container.
    Container,
    /// A network.
    Network,
    /// A volume.
    Volume,
}

impl ResourceKind {
    /// Stable name used in the journal.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Network => "network",
            Self::Volume => "volume",
        }
    }
}

/// A resource carrying Lifeboat labels.
#[derive(Debug, Clone)]
pub struct OwnedResource {
    /// Kind.
    pub kind: ResourceKind,
    /// Name.
    pub name: String,
    /// All labels.
    pub labels: BTreeMap<String, String>,
}
