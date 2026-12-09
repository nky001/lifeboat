//! An in-memory [`ContainerRuntime`] for orchestration tests.
//!
//! It models just enough behaviour to run the whole pipeline, and records every
//! operation so that tests can assert what happened to production.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use lifeboat_core::deployment::{
    Dependency, DependencyCondition, Deployment, EnvVar, Mount, MountKind, RunningContainer,
    Service, ServiceRole, VolumeDecl,
};
use lifeboat_core::ids::InstallId;
use lifeboat_core::image::ImageRef;
use lifeboat_core::ownership::{LABEL_INSTALL, LABEL_MANAGED};
use lifeboat_core::runtime::*;
use lifeboat_core::secret::Secret;

pub(crate) const PRODUCTION_VOLUMES: [&str; 2] = ["p_media", "p_pgdata"];
pub(crate) const PRODUCTION_CONTAINERS: [&str; 2] = ["prod-db", "prod-web"];
pub(crate) const SECRET: &str = "super-secret-value-123";

/// The two-service deployment used by the tests.
pub(crate) fn deployment() -> Deployment {
    let volume = |name: &str, target: &str| Mount {
        kind: MountKind::Volume(name.into()),
        target: target.into(),
        read_only: false,
    };
    let running = |id: &str, image: &str| {
        Some(RunningContainer {
            id: id.into(),
            image_id: format!("sha256:{image}"),
            running: true,
        })
    };
    let db = Service {
        name: "db".into(),
        image: ImageRef::parse("postgres:16").ok(),
        role: ServiceRole::Postgres,
        mounts: vec![volume("p_pgdata", "/var/lib/postgresql/data")],
        running: running("prod-db", "postgres:16"),
        ..Service::default()
    };
    let web = Service {
        name: "web".into(),
        image: ImageRef::parse("example/web:1").ok(),
        mounts: vec![volume("p_media", "/media")],
        environment: vec![EnvVar {
            name: "SECRET_KEY".into(),
            value: Secret::new(SECRET),
        }],
        depends_on: vec![Dependency {
            service: "db".into(),
            condition: DependencyCondition::Started,
        }],
        running: running("prod-web", "example/web:1"),
        ..Service::default()
    };
    Deployment {
        project: "p".into(),
        services: [("db".to_owned(), db), ("web".to_owned(), web)].into(),
        volumes: PRODUCTION_VOLUMES
            .iter()
            .map(|v| {
                (
                    (*v).to_owned(),
                    VolumeDecl {
                        engine_name: (*v).to_owned(),
                        driver: "local".into(),
                        ..VolumeDecl::default()
                    },
                )
            })
            .collect(),
        ..Deployment::default()
    }
}

#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) volumes: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) networks: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) containers: BTreeMap<String, ContainerSpec>,
    pub(crate) created: Vec<ContainerSpec>,
    pub(crate) removed: Vec<String>,
    pub(crate) production_execs: Vec<Vec<String>>,
    /// Database sessions open in production, by application name. As with a real
    /// engine, they outlive the caller that started them.
    pub(crate) sessions: Vec<String>,
    /// Every command run in production, with its environment.
    pub(crate) production_requests: Vec<(Vec<String>, Vec<String>)>,
    /// Driver options of volumes, as the engine reports them.
    pub(crate) volume_options: BTreeMap<String, BTreeMap<String, String>>,
    /// A creation the engine had accepted but not finished when the caller died.
    /// It completes during the first removal.
    pub(crate) in_flight: Option<ContainerSpec>,
}

#[derive(Debug)]
pub(crate) struct FakeRuntime {
    pub(crate) engine_version: String,
    pub(crate) fail_creates: bool,
    /// A host-side gateway on new networks, as a plain `--internal` network has.
    pub(crate) leaky_network: bool,
    /// Documents the application reports in each environment.
    pub(crate) documents: (u64, u64),
    /// Documents it reports when the previous versions run on the upgraded data.
    /// Unset: the same as before the upgrade.
    pub(crate) rollback_documents: Option<u64>,
    /// Exporting the upgraded database fails.
    pub(crate) fail_rollback_export: bool,
    /// Everything on this side stops after start-up, as when the engine
    /// restarts or someone else stops the containers.
    pub(crate) disrupted_side: Option<&'static str>,
    /// The engine's data directory.
    pub(crate) data_root: String,
    /// Databases the production server reports.
    pub(crate) databases: &'static str,
    /// Never answer an HTTP check, to interrupt a run after its snapshot.
    pub(crate) hang_on_http: bool,
    /// `pg_dump` never returns, as when it waits for a lock.
    pub(crate) hang_on_dump: bool,
    /// The production containers are paused: their processes resume later.
    pub(crate) production_paused: bool,
    /// Stopping a database session fails.
    pub(crate) sessions_cannot_be_stopped: bool,
    /// Never finish this helper, to test cancellation.
    pub(crate) hang_on_copy: bool,
    pub(crate) state: Mutex<State>,
}

impl Default for FakeRuntime {
    fn default() -> Self {
        Self {
            engine_version: "29.0.0".into(),
            fail_creates: false,
            leaky_network: false,
            documents: (100, 100),
            rollback_documents: None,
            fail_rollback_export: false,
            disrupted_side: None,
            data_root: "/var/lib/docker".into(),
            databases: r#"["app"]"#,
            hang_on_copy: false,
            hang_on_dump: false,
            sessions_cannot_be_stopped: false,
            production_paused: false,
            hang_on_http: false,
            state: Mutex::new(State::default()),
        }
    }
}

impl FakeRuntime {
    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub(crate) fn add_volume(&self, name: &str, labels: BTreeMap<String, String>) {
        self.state().volumes.insert(name.into(), labels);
    }

    pub(crate) fn volume_names(&self) -> Vec<String> {
        self.state().volumes.keys().cloned().collect()
    }

    fn check_create(&self) -> RuntimeResult<()> {
        if self.fail_creates {
            Err(RuntimeError::Failed {
                operation: "create",
                message: "injected failure".into(),
            })
        } else {
            Ok(())
        }
    }

    fn script_of(&self, id: &str) -> String {
        self.state()
            .containers
            .get(id)
            .and_then(|c| c.command.as_ref())
            .and_then(|c| c.last().cloned())
            .unwrap_or_default()
    }
}

fn ok(stdout: impl Into<Vec<u8>>) -> RuntimeResult<ExecOutput> {
    Ok(ExecOutput {
        stdout: stdout.into(),
        ..ExecOutput::default()
    })
}

#[async_trait]
impl ContainerRuntime for FakeRuntime {
    async fn engine_info(&self) -> RuntimeResult<EngineInfo> {
        Ok(EngineInfo {
            version: self.engine_version.clone(),
            os: "linux".into(),
            architecture: "amd64".into(),
            data_root: self.data_root.clone(),
            ..EngineInfo::default()
        })
    }

    async fn compose_projects(&self) -> RuntimeResult<Vec<ComposeProject>> {
        Ok(Vec::new())
    }

    async fn project_containers(&self, _: &str) -> RuntimeResult<Vec<ProjectContainer>> {
        Ok(["db", "web"]
            .iter()
            .map(|s| ProjectContainer {
                id: format!("prod-{s}"),
                service: (*s).into(),
                image_id: String::new(),
                running: true,
            })
            .collect())
    }

    async fn inspect_image(&self, reference: &str) -> RuntimeResult<Option<ImageInfo>> {
        let id = if reference.starts_with("sha256:") {
            reference.to_owned()
        } else {
            format!("sha256:{reference}")
        };
        Ok(Some(ImageInfo {
            id,
            os: "linux".into(),
            architecture: "amd64".into(),
            ..ImageInfo::default()
        }))
    }

    async fn pull_image(&self, _: &str) -> RuntimeResult<()> {
        Ok(())
    }

    async fn inspect_volume(&self, name: &str) -> RuntimeResult<Option<VolumeInfo>> {
        let state = self.state();
        Ok(state.volumes.get(name).map(|labels| VolumeInfo {
            name: name.into(),
            driver: "local".into(),
            options: state.volume_options.get(name).cloned().unwrap_or_default(),
            labels: labels.clone(),
        }))
    }

    async fn create_volume(&self, spec: &VolumeSpec) -> RuntimeResult<()> {
        self.check_create()?;
        self.add_volume(&spec.name, spec.labels.clone());
        Ok(())
    }

    async fn remove_volume(&self, name: &str) -> RuntimeResult<()> {
        let mut state = self.state();
        if let Some(late) = state.in_flight.take() {
            state.containers.insert(late.name.clone(), late);
        }
        // As Docker does: a volume mounted by any container cannot be removed.
        let in_use = state
            .containers
            .values()
            .any(|c| c.volumes.iter().any(|v| v.volume == name));
        if in_use {
            return Err(RuntimeError::Failed {
                operation: "remove volume",
                message: "volume is in use".into(),
            });
        }
        state.volumes.remove(name);
        state.removed.push(name.into());
        Ok(())
    }

    async fn create_network(&self, spec: &NetworkSpec) -> RuntimeResult<String> {
        self.check_create()?;
        self.state()
            .networks
            .insert(spec.name.clone(), spec.labels.clone());
        Ok(spec.name.clone())
    }

    async fn inspect_network(&self, name: &str) -> RuntimeResult<Option<NetworkInfo>> {
        let leaky = self.leaky_network;
        Ok(self.state().networks.get(name).map(|labels| NetworkInfo {
            internal: true,
            gateways: if leaky {
                vec!["172.18.0.1".into()]
            } else {
                Vec::new()
            },
            options: [(
                "com.docker.network.bridge.gateway_mode_ipv4".to_owned(),
                "isolated".to_owned(),
            )]
            .into(),
            labels: labels.clone(),
            ..NetworkInfo::default()
        }))
    }

    async fn remove_network(&self, name: &str) -> RuntimeResult<()> {
        let mut state = self.state();
        state.networks.remove(name);
        state.removed.push(name.into());
        Ok(())
    }

    async fn create_container(&self, spec: &ContainerSpec) -> RuntimeResult<String> {
        self.check_create()?;
        let mut state = self.state();
        state.containers.insert(spec.name.clone(), spec.clone());
        state.created.push(spec.clone());
        Ok(spec.name.clone())
    }

    async fn start_container(&self, _: &str) -> RuntimeResult<()> {
        Ok(())
    }

    async fn inspect_container(&self, id: &str) -> RuntimeResult<Option<ContainerState>> {
        let disrupted = self
            .disrupted_side
            .is_some_and(|side| id.contains(&format!("-{side}-")));
        if PRODUCTION_CONTAINERS.contains(&id) {
            return Ok(Some(ContainerState {
                status: if self.production_paused {
                    ContainerStatus::Other
                } else {
                    ContainerStatus::Running
                },
                ..ContainerState::default()
            }));
        }
        Ok(self.state().containers.get(id).map(|spec| ContainerState {
            status: if disrupted {
                ContainerStatus::Exited
            } else {
                ContainerStatus::Running
            },
            exit_code: if disrupted { 137 } else { 0 },
            labels: spec.labels.clone(),
            ..ContainerState::default()
        }))
    }

    async fn wait_container(&self, id: &str) -> RuntimeResult<i64> {
        if self.hang_on_copy && id.contains("capture-copy") {
            std::future::pending::<()>().await;
        }
        Ok(0)
    }

    async fn remove_container(&self, id: &str) -> RuntimeResult<()> {
        let mut state = self.state();
        state.containers.remove(id);
        state.removed.push(id.into());
        Ok(())
    }

    async fn logs(&self, id: &str, _: u32, _: usize) -> RuntimeResult<String> {
        let script = self.script_of(id);
        Ok(if script.contains("du -sb") {
            "dir 1000".into()
        } else if script.contains("df -B1") {
            "999999999999".into()
        } else {
            // An application that carelessly logs its secret.
            format!("started with key {SECRET}\n")
        })
    }

    async fn memory_usage(&self, _: &str) -> RuntimeResult<Option<u64>> {
        Ok(Some(10 << 20))
    }

    async fn exec(&self, id: &str, request: ExecRequest) -> RuntimeResult<ExecOutput> {
        if PRODUCTION_CONTAINERS.contains(&id) {
            let mut state = self.state();
            state.production_execs.push(request.command.clone());
            state
                .production_requests
                .push((request.command.clone(), request.env.clone()));
        }
        let program = request.command.first().map(String::as_str);
        if self.hang_on_dump && program == Some("pg_dump") {
            let name = request
                .env
                .iter()
                .find_map(|e| e.strip_prefix("PGAPPNAME="))
                .unwrap_or("pg_dump")
                .to_owned();
            self.state().sessions.push(name);
            std::future::pending::<()>().await;
        }
        if self.fail_rollback_export && program == Some("pg_dump") && id.contains("-candidate-") {
            return Ok(ExecOutput {
                exit_code: 1,
                stderr: b"pg_dump: error: out of shared memory".to_vec(),
                ..ExecOutput::default()
            });
        }
        if let Some(sql) = request
            .command
            .iter()
            .find(|a| a.contains("pg_terminate_backend"))
        {
            if self.sessions_cannot_be_stopped {
                return Ok(ExecOutput {
                    exit_code: 2,
                    stderr: b"permission denied".to_vec(),
                    ..ExecOutput::default()
                });
            }
            let mut state = self.state();
            let before = state.sessions.len();
            state.sessions.retain(|s| !sql.contains(&format!("'{s}'")));
            return ok(format!("{}\n", before - state.sessions.len()));
        }
        if let Some(path) = &request.stdout_file {
            std::fs::write(path, b"dump").map_err(|e| RuntimeError::Io {
                operation: "exec",
                message: e.to_string(),
            })?;
            return ok("");
        }
        let stdin = match &request.stdin {
            ExecInput::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        };
        match request.command.first().map(String::as_str) {
            Some("sh") => ok("tools=ok\nipv4_default_routes=0\nipv6_default_routes=0\n\
                              ipv4_egress=7\nipv6_egress=7\nexternal_dns=1\nhost_dns=1\n"),
            Some("psql") if request.command.iter().any(|a| a == "--command") => ok(self.databases),
            Some("psql") if stdin.contains("json_build_object") => ok(
                r#"{"tables":{"public.docs":{"rows":3,"columns":{"id":"integer"}}},"invalid":[]}"#,
            ),
            Some("curl") if stdin.contains("url =") => {
                if self.hang_on_http {
                    std::future::pending::<()>().await;
                }
                let count = if id.contains("-candidate-") {
                    self.documents.1
                } else if id.contains("-rollback-") {
                    self.rollback_documents.unwrap_or(self.documents.0)
                } else {
                    self.documents.0
                };
                ok(format!(
                    "{{\"count\":{count}}}\n__lifeboat_status__ 200 0.010"
                ))
            }
            _ => ok(""),
        }
    }

    async fn export_path(&self, _: &str, _: &str) -> RuntimeResult<ByteStream> {
        // An empty tar archive: two zero blocks.
        Ok(futures_util::stream::iter(vec![Ok(Bytes::from(vec![0u8; 1024]))]).boxed())
    }

    async fn import_archive(&self, _: &str, _: &str, _: Vec<u8>) -> RuntimeResult<()> {
        Ok(())
    }

    async fn owned_resources(&self, install: &InstallId) -> RuntimeResult<Vec<OwnedResource>> {
        let state = self.state();
        let ours = |labels: &BTreeMap<String, String>| {
            labels.get(LABEL_MANAGED).is_some_and(|v| v == "true")
                && labels
                    .get(LABEL_INSTALL)
                    .is_some_and(|v| v == install.as_str())
        };
        let make = |kind, name: &String, labels: &BTreeMap<String, String>| OwnedResource {
            kind,
            name: name.clone(),
            labels: labels.clone(),
        };
        Ok(state
            .containers
            .iter()
            .filter(|(_, c)| ours(&c.labels))
            .map(|(n, c)| make(ResourceKind::Container, n, &c.labels))
            .chain(
                state
                    .networks
                    .iter()
                    .filter(|(_, l)| ours(l))
                    .map(|(n, l)| make(ResourceKind::Network, n, l)),
            )
            .chain(
                state
                    .volumes
                    .iter()
                    .filter(|(_, l)| ours(l))
                    .map(|(n, l)| make(ResourceKind::Volume, n, l)),
            )
            .collect())
    }
}
