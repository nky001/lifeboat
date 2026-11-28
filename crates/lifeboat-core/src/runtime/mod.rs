//! The container-runtime port.
//!
//! The engine and verifiers depend only on this trait. Docker is one adapter
//! (`lifeboat-docker`); another runtime can be added without touching
//! orchestration, and tests substitute an in-memory fake.

mod spec;
mod types;

pub use spec::{CaptureSource, ContainerSpec, NetworkSpec, VolumeMount, VolumeSpec};
pub use types::{
    ComposeProject, ContainerState, ContainerStatus, EngineInfo, ExecInput, ExecOutput,
    ExecRequest, HealthState, ImageInfo, NetworkInfo, OwnedResource, ProjectContainer,
    ResourceKind, VolumeInfo,
};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream::BoxStream;

use crate::ids::InstallId;

/// A stream of bytes, used so large archives never sit in memory.
pub type ByteStream = BoxStream<'static, Result<Bytes, RuntimeError>>;

/// A runtime operation that failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RuntimeError {
    /// The engine cannot be reached.
    #[error("cannot reach the container engine: {0}")]
    Unavailable(String),
    /// The object does not exist.
    #[error("{kind} {name:?} was not found")]
    NotFound {
        /// Object kind.
        kind: &'static str,
        /// Object name or ID.
        name: String,
    },
    /// The engine refused or failed the operation.
    #[error("container engine operation `{operation}` failed: {message}")]
    Failed {
        /// Operation name.
        operation: &'static str,
        /// Engine message.
        message: String,
    },
    /// Local file I/O for a streaming operation failed.
    #[error("local I/O during `{operation}` failed: {message}")]
    Io {
        /// Operation name.
        operation: &'static str,
        /// I/O error message.
        message: String,
    },
}

/// Convenience alias.
pub type RuntimeResult<T> = Result<T, RuntimeError>;

/// Operations Lifeboat needs from a container runtime.
///
/// Methods that delete take a name or ID and delete exactly that object; callers
/// are responsible for the ownership check, which lives in one place in the
/// engine so that no adapter can forget it.
#[async_trait]
pub trait ContainerRuntime: Send + Sync + std::fmt::Debug {
    /// Engine facts.
    async fn engine_info(&self) -> RuntimeResult<EngineInfo>;
    /// Every Compose project that has containers, sorted by name.
    async fn compose_projects(&self) -> RuntimeResult<Vec<ComposeProject>>;
    /// All containers, running or not, of a Compose project.
    async fn project_containers(&self, project: &str) -> RuntimeResult<Vec<ProjectContainer>>;
    /// Local image metadata, or `None` when the image is not present.
    async fn inspect_image(&self, reference: &str) -> RuntimeResult<Option<ImageInfo>>;
    /// Pulls an image.
    async fn pull_image(&self, reference: &str) -> RuntimeResult<()>;

    /// Volume metadata, or `None` when it does not exist.
    async fn inspect_volume(&self, name: &str) -> RuntimeResult<Option<VolumeInfo>>;
    /// Creates a volume.
    async fn create_volume(&self, spec: &VolumeSpec) -> RuntimeResult<()>;
    /// Removes a volume.
    async fn remove_volume(&self, name: &str) -> RuntimeResult<()>;

    /// Creates a network and returns its ID.
    async fn create_network(&self, spec: &NetworkSpec) -> RuntimeResult<String>;
    /// Network metadata, or `None` when it does not exist.
    async fn inspect_network(&self, name: &str) -> RuntimeResult<Option<NetworkInfo>>;
    /// Removes a network.
    async fn remove_network(&self, name: &str) -> RuntimeResult<()>;

    /// Creates a container and returns its ID.
    async fn create_container(&self, spec: &ContainerSpec) -> RuntimeResult<String>;
    /// Starts a container.
    async fn start_container(&self, id: &str) -> RuntimeResult<()>;
    /// Container state, or `None` when it does not exist.
    async fn inspect_container(&self, id: &str) -> RuntimeResult<Option<ContainerState>>;
    /// Waits for a container to exit and returns its status code.
    async fn wait_container(&self, id: &str) -> RuntimeResult<i64>;
    /// Force-removes a container, running or not, and its anonymous volumes.
    async fn remove_container(&self, id: &str) -> RuntimeResult<()>;
    /// The last `max_lines` log lines, bounded to `max_bytes`.
    async fn logs(&self, id: &str, max_lines: u32, max_bytes: usize) -> RuntimeResult<String>;
    /// Current memory use in bytes, when the engine reports it.
    async fn memory_usage(&self, id: &str) -> RuntimeResult<Option<u64>>;

    /// Runs a command inside a running container.
    async fn exec(&self, id: &str, request: ExecRequest) -> RuntimeResult<ExecOutput>;
    /// A tar stream of a path inside a container. Works on stopped containers.
    async fn export_path(&self, id: &str, path: &str) -> RuntimeResult<ByteStream>;
    /// Extracts a tar archive into a directory of a container.
    async fn import_archive(&self, id: &str, directory: &str, tar: Vec<u8>) -> RuntimeResult<()>;

    /// Every resource labelled as managed by this installation.
    async fn owned_resources(&self, install: &InstallId) -> RuntimeResult<Vec<OwnedResource>>;
}
