//! Running `docker compose config`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::DiscoveryError;

const DEFAULT_FILES: &[&str] = &[
    "compose.yaml",
    "compose.yml",
    "docker-compose.yaml",
    "docker-compose.yml",
];

const TIMEOUT: Duration = Duration::from_secs(60);

/// What to resolve.
#[derive(Debug, Clone)]
pub struct ComposeSource {
    /// Compose files in override order.
    pub files: Vec<PathBuf>,
    /// Explicit project name.
    pub project: Option<String>,
}

impl ComposeSource {
    /// Uses `files` when given, otherwise the conventional file in `directory`.
    pub fn resolve(
        files: Vec<PathBuf>,
        project: Option<String>,
        directory: &Path,
    ) -> Result<Self, DiscoveryError> {
        let files = if files.is_empty() {
            let found = DEFAULT_FILES
                .iter()
                .map(|name| directory.join(name))
                .find(|path| path.is_file())
                .ok_or_else(|| DiscoveryError::NoComposeFile(directory.display().to_string()))?;
            vec![found]
        } else {
            files
        };
        Ok(Self { files, project })
    }
}

/// The `docker compose` command line.
#[derive(Debug, Clone)]
pub struct ComposeCli {
    program: String,
}

impl Default for ComposeCli {
    fn default() -> Self {
        Self {
            program: "docker".into(),
        }
    }
}

impl ComposeCli {
    /// The Compose plugin version.
    pub async fn version(&self) -> Result<String, DiscoveryError> {
        let output = self
            .run(vec!["compose".into(), "version".into(), "--short".into()])
            .await?;
        Ok(output.trim().to_owned())
    }

    /// The fully resolved project as JSON.
    ///
    /// The output contains resolved environment values, so it is parsed
    /// immediately and never logged or written to disk.
    pub async fn config_json(&self, source: &ComposeSource) -> Result<String, DiscoveryError> {
        let mut args: Vec<std::ffi::OsString> = vec!["compose".into()];
        for file in &source.files {
            args.push("--file".into());
            args.push(file.into());
        }
        if let Some(project) = &source.project {
            args.push("--project-name".into());
            args.push(project.into());
        }
        // Include every profile so that the safety assessment sees all services.
        args.extend(["--profile", "*", "config", "--format", "json"].map(Into::into));
        self.run(args).await
    }

    async fn run(&self, args: Vec<std::ffi::OsString>) -> Result<String, DiscoveryError> {
        let mut command = Command::new(&self.program);
        command.args(args).stdin(Stdio::null()).kill_on_drop(true);
        let output = tokio::time::timeout(TIMEOUT, command.output())
            .await
            .map_err(|_| DiscoveryError::ComposeUnavailable("timed out after 60s".into()))?
            .map_err(|e| DiscoveryError::ComposeUnavailable(e.to_string()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(DiscoveryError::ComposeRejected(stderr.trim().to_owned()));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| DiscoveryError::UnexpectedModel("output is not UTF-8".into()))
    }
}
