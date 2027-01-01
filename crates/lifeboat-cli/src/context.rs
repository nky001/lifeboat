//! Wiring: configuration, state directory, runtime and plans.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lifeboat_adapters::Registry;
use lifeboat_config::{Config, FILE_NAME, RollbackMode};
use lifeboat_core::deployment::Deployment;
use lifeboat_core::ids::InstallId;
use lifeboat_core::runtime::ContainerRuntime;
use lifeboat_discovery::{
    ComposeCli, ComposeSource, Detection, attach_running, detect_project, parse_compose_config,
};
use lifeboat_docker::DockerRuntime;
use lifeboat_engine::{Engine, Plan, build_plan};
use lifeboat_journal::Journal;
use serde::{Deserialize, Serialize};

use crate::args::{Global, Target};
use crate::error::CliError;
use crate::ui::{LineProgress, Ui};

/// A loaded configuration and the directory its relative paths refer to.
#[derive(Debug)]
pub(crate) struct Loaded {
    pub(crate) config: Config,
    pub(crate) path: Option<PathBuf>,
    pub(crate) base: PathBuf,
}

fn current_dir() -> Result<PathBuf, CliError> {
    std::env::current_dir().map_err(|e| CliError::io("cannot read the working directory", e))
}

/// Loads `--config`, or `./lifeboat.toml` if present, or defaults.
pub(crate) fn load_config(explicit: Option<&Path>) -> Result<Loaded, CliError> {
    let cwd = current_dir()?;
    let path = match explicit {
        Some(path) => Some(cwd.join(path)),
        None => Some(cwd.join(FILE_NAME)).filter(|p| p.is_file()),
    };
    let (config, base) = match &path {
        Some(path) => (
            lifeboat_config::load(path)?,
            path.parent().map_or_else(|| cwd.clone(), Path::to_path_buf),
        ),
        None => (
            lifeboat_config::parse(&format!("version = {}", lifeboat_config::SCHEMA_VERSION))?,
            cwd,
        ),
    };
    Ok(Loaded { config, path, base })
}

/// The built-in adapters plus any listed in the configuration.
pub(crate) fn registry(loaded: &Loaded) -> Result<Registry, CliError> {
    let mut registry = Registry::builtin()?;
    for manifest in &loaded.config.adapters.manifests {
        registry.add_file(&loaded.base.join(manifest))?;
    }
    Ok(registry)
}

/// What a run was asked to do. Stored in the journal so that it can be resumed.
/// It names files and images only; it never contains secret values.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Request {
    pub(crate) config: Option<PathBuf>,
    pub(crate) compose: Vec<PathBuf>,
    pub(crate) project: Option<String>,
    pub(crate) candidates: Vec<(String, String)>,
    /// Overrides `rehearsal.rollback`. Absent in runs started by older versions.
    #[serde(default)]
    pub(crate) rollback: Option<RollbackMode>,
    /// The database service of `lifeboat upgrade`.
    #[serde(default)]
    pub(crate) upgrade: Option<String>,
}

impl Request {
    /// Resolves a command-line target against the configuration. Flags win.
    pub(crate) fn new(loaded: &Loaded, target: &Target) -> Result<Self, CliError> {
        let cwd = current_dir()?;
        let from_flags: Vec<PathBuf> = target.compose.iter().map(|p| cwd.join(p)).collect();
        let compose = if from_flags.is_empty() {
            loaded
                .config
                .deployment
                .compose_files
                .iter()
                .map(|p| loaded.base.join(p))
                .collect()
        } else {
            from_flags
        };
        let source = ComposeSource::resolve(compose, None, &loaded.base)?;
        Ok(Self {
            config: loaded.path.clone(),
            compose: source.files,
            project: target
                .project
                .clone()
                .or_else(|| loaded.config.deployment.project.clone()),
            candidates: target.candidate.clone(),
            rollback: target.rollback.map(Into::into),
            upgrade: None,
        })
    }

    fn apply(&self, config: &mut Config) {
        for (service, image) in &self.candidates {
            config
                .candidate
                .images
                .insert(service.clone(), image.clone());
        }
        if let Some(mode) = self.rollback {
            config.rehearsal.rollback = mode;
        }
        config.rehearsal.upgrade.clone_from(&self.upgrade);
    }

    /// When no project was named, finds the running one that was started from
    /// these files. The result is stored in the request so that a resume uses
    /// the same deployment. Returns a note for the user when a name was chosen.
    pub(crate) async fn select_project(
        &mut self,
        runtime: &dyn ContainerRuntime,
    ) -> Result<Option<String>, CliError> {
        if self.project.is_some() {
            return Ok(None);
        }
        let default_name = self.discover(runtime).await?.project;
        let projects = runtime.compose_projects().await?;
        match detect_project(&default_name, &self.compose, &projects) {
            Detection::Default | Detection::NotRunning => Ok(None),
            Detection::Found(name) => {
                self.project = Some(name.clone());
                Ok(Some(format!(
                    "using project {name:?}: it was started from these Compose files \
                     (the directory name would give {default_name:?})"
                )))
            }
            Detection::Ambiguous(names) => Err(CliError::usage(
                format!(
                    "several running projects were started from these files: {}",
                    names.join(", ")
                ),
                "Choose one with --project <name> or `deployment.project`.",
            )),
        }
    }

    /// Discovers the deployment and attaches production containers.
    pub(crate) async fn discover(
        &self,
        runtime: &dyn ContainerRuntime,
    ) -> Result<Deployment, CliError> {
        let source = ComposeSource {
            files: self.compose.clone(),
            project: self.project.clone(),
        };
        let json = ComposeCli::default().config_json(&source).await?;
        let mut deployment = parse_compose_config(&json)?;
        deployment.compose_files = self
            .compose
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        attach_running(&mut deployment, runtime).await?;
        Ok(deployment)
    }

    /// Builds the plan this request describes.
    pub(crate) async fn plan(
        &self,
        runtime: &dyn ContainerRuntime,
        mut loaded: Loaded,
    ) -> Result<Plan, CliError> {
        let registry = registry(&loaded)?;
        self.apply(&mut loaded.config);
        let deployment = self.discover(runtime).await?;
        Ok(
            build_plan(runtime, deployment, loaded.config, &registry, &|name| {
                std::env::var(name).ok()
            })
            .await?,
        )
    }
}

/// Connects to Docker.
pub(crate) async fn runtime() -> Result<Arc<DockerRuntime>, CliError> {
    Ok(Arc::new(DockerRuntime::connect().await?))
}

/// `--state-dir`, else the XDG state directory.
pub(crate) fn state_dir(global: &Global) -> Result<PathBuf, CliError> {
    if let Some(dir) = &global.state_dir {
        return Ok(current_dir()?.join(dir));
    }
    let from = |variable: &str| {
        std::env::var_os(variable)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    from("XDG_STATE_HOME")
        .or_else(|| from("HOME").map(|h| h.join(".local/state")))
        .or_else(|| from("LOCALAPPDATA"))
        .map(|p| p.join("lifeboat"))
        .ok_or_else(|| {
            CliError::usage(
                "cannot determine a state directory",
                "Pass --state-dir <dir>.",
            )
        })
}

/// Opens the journal, creating the installation identity on first use.
pub(crate) fn journal(global: &Global) -> Result<Arc<Journal>, CliError> {
    let dir = state_dir(global)?;
    let seed = format!(
        "{:?}-{}-{}",
        jiff::Timestamp::now(),
        std::process::id(),
        dir.display()
    );
    let install: InstallId = blake3::hash(seed.as_bytes()).to_hex()[..16]
        .parse()
        .map_err(|e| CliError::io("cannot create an installation id", e))?;
    Ok(Arc::new(Journal::open(&dir, &install)?))
}

/// The engine with all adapters wired.
pub(crate) async fn engine(global: &Global, ui: Ui) -> Result<Engine, CliError> {
    Ok(Engine {
        runtime: runtime().await?,
        journal: journal(global)?,
        progress: Arc::new(LineProgress { ui }),
    })
}
