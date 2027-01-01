//! The [`ContainerRuntime`] implementation.

use std::collections::{BTreeMap, HashMap, VecDeque};

use async_trait::async_trait;
use bollard::models::VolumeCreateRequest;
use bollard::query_parameters::{
    CreateContainerOptions, CreateImageOptions, DownloadFromContainerOptions,
    ListContainersOptions, ListNetworksOptions, ListVolumesOptions, LogsOptions,
    RemoveContainerOptions, RemoveVolumeOptions, StatsOptions, UploadToContainerOptions,
    WaitContainerOptions,
};
use futures_util::StreamExt;
use lifeboat_core::ids::InstallId;
use lifeboat_core::ownership::{LABEL_INSTALL, LABEL_MANAGED};
use lifeboat_core::runtime::{
    ByteStream, ComposeProject, ContainerRuntime, ContainerSpec, ContainerState, EngineInfo,
    ExecOutput, ExecRequest, ImageInfo, NetworkInfo, NetworkSpec, OwnedResource, ProjectContainer,
    ResourceKind, RuntimeError, RuntimeResult, VolumeInfo, VolumeSpec,
};

use crate::DockerRuntime;
use crate::convert::{container_body, container_state, network_info, network_request};
use crate::error::{failed, ignore_missing, optional};

const COMPOSE_PROJECT: &str = "com.docker.compose.project";
const COMPOSE_SERVICE: &str = "com.docker.compose.service";
const COMPOSE_ONEOFF: &str = "com.docker.compose.oneoff";
const COMPOSE_CONFIG_FILES: &str = "com.docker.compose.project.config_files";

fn label_filter(labels: &[String]) -> Option<HashMap<String, Vec<String>>> {
    Some(HashMap::from([("label".to_owned(), labels.to_vec())]))
}

/// Drops the first line of a tail that was cut by size. A cut line can hold the
/// end of a secret, which redaction would no longer recognize.
fn without_cut_line(tail: &str) -> String {
    tail.split_once('\n')
        .map_or_else(String::new, |(_, rest)| rest.to_owned())
}

#[async_trait]
impl ContainerRuntime for DockerRuntime {
    async fn engine_info(&self) -> RuntimeResult<EngineInfo> {
        let unavailable = |e: bollard::errors::Error| RuntimeError::Unavailable(e.to_string());
        let version = self.docker.version().await.map_err(unavailable)?;
        let info = self.docker.info().await.map_err(unavailable)?;
        Ok(EngineInfo {
            version: version.version.unwrap_or_default(),
            os: version.os.unwrap_or_default(),
            // `version` reports the OCI spelling (amd64); `info` does not.
            architecture: version.arch.unwrap_or_default(),
            cpus: info.ncpu.unwrap_or(0).max(0).unsigned_abs(),
            memory_bytes: info.mem_total.unwrap_or(0).max(0).unsigned_abs(),
            data_root: info.docker_root_dir.unwrap_or_default(),
            security_options: info.security_options.unwrap_or_default(),
        })
    }

    async fn compose_projects(&self) -> RuntimeResult<Vec<ComposeProject>> {
        let containers = self
            .docker
            .list_containers(Some(ListContainersOptions {
                all: true,
                filters: label_filter(&[COMPOSE_PROJECT.to_owned()]),
                ..Default::default()
            }))
            .await
            .map_err(failed("list containers"))?;
        let mut projects: BTreeMap<String, ComposeProject> = BTreeMap::new();
        for container in containers {
            let labels = container.labels.unwrap_or_default();
            let Some(name) = labels.get(COMPOSE_PROJECT) else {
                continue;
            };
            let project = projects
                .entry(name.clone())
                .or_insert_with(|| ComposeProject {
                    name: name.clone(),
                    ..ComposeProject::default()
                });
            if let Some(files) = labels.get(COMPOSE_CONFIG_FILES) {
                for file in files.split(',').filter(|f| !f.is_empty()) {
                    if !project.config_files.iter().any(|f| f == file) {
                        project.config_files.push(file.to_owned());
                    }
                }
            }
            if container.state.is_some_and(|s| s.to_string() == "running") {
                project.running += 1;
            }
        }
        Ok(projects.into_values().collect())
    }

    async fn project_containers(&self, project: &str) -> RuntimeResult<Vec<ProjectContainer>> {
        let containers = self
            .docker
            .list_containers(Some(ListContainersOptions {
                all: true,
                filters: label_filter(&[format!("{COMPOSE_PROJECT}={project}")]),
                ..Default::default()
            }))
            .await
            .map_err(failed("list containers"))?;
        Ok(containers
            .into_iter()
            .filter_map(|c| {
                let labels = c.labels.unwrap_or_default();
                if labels.get(COMPOSE_ONEOFF).is_some_and(|v| v == "True") {
                    return None;
                }
                Some(ProjectContainer {
                    id: c.id?,
                    service: labels.get(COMPOSE_SERVICE)?.clone(),
                    image_id: c.image_id.unwrap_or_default(),
                    running: c.state.is_some_and(|s| s.to_string() == "running"),
                })
            })
            .collect())
    }

    async fn inspect_image(&self, reference: &str) -> RuntimeResult<Option<ImageInfo>> {
        let found = optional("inspect image", self.docker.inspect_image(reference).await)?;
        Ok(found.map(|i| ImageInfo {
            id: i.id.unwrap_or_default(),
            repo_digests: i.repo_digests.unwrap_or_default(),
            os: i.os.unwrap_or_default(),
            architecture: i.architecture.unwrap_or_default(),
            size_bytes: i.size.unwrap_or(0).max(0).unsigned_abs(),
            postgres_major: i
                .config
                .and_then(|c| c.env)
                .into_iter()
                .flatten()
                .find_map(|v| v.strip_prefix("PG_MAJOR=")?.parse().ok()),
        }))
    }

    async fn pull_image(&self, reference: &str) -> RuntimeResult<()> {
        // Without a tag or digest the Engine API pulls every tag in the
        // repository.
        let last_segment = reference.rsplit('/').next().unwrap_or(reference);
        let from_image = if reference.contains('@') || last_segment.contains(':') {
            reference.to_owned()
        } else {
            format!("{reference}:latest")
        };
        let mut progress = self.docker.create_image(
            Some(CreateImageOptions {
                from_image: Some(from_image),
                ..Default::default()
            }),
            None,
            None,
        );
        while let Some(step) = progress.next().await {
            step.map_err(failed("pull image"))?;
        }
        Ok(())
    }

    async fn inspect_volume(&self, name: &str) -> RuntimeResult<Option<VolumeInfo>> {
        let found = optional("inspect volume", self.docker.inspect_volume(name).await)?;
        Ok(found.map(|v| VolumeInfo {
            name: v.name,
            driver: v.driver,
            options: v.options.into_iter().collect(),
            labels: v.labels.into_iter().collect(),
        }))
    }

    async fn create_volume(&self, spec: &VolumeSpec) -> RuntimeResult<()> {
        // `volume create` silently returns an existing volume of the same name,
        // which Lifeboat must never adopt.
        if self.inspect_volume(&spec.name).await?.is_some() {
            return Err(RuntimeError::Failed {
                operation: "create volume",
                message: format!("volume {:?} already exists", spec.name),
            });
        }
        self.docker
            .create_volume(VolumeCreateRequest {
                name: Some(spec.name.clone()),
                driver: Some("local".into()),
                labels: Some(spec.labels.clone().into_iter().collect()),
                ..Default::default()
            })
            .await
            .map_err(failed("create volume"))?;
        Ok(())
    }

    async fn remove_volume(&self, name: &str) -> RuntimeResult<()> {
        ignore_missing(
            "remove volume",
            self.docker
                .remove_volume(name, None::<RemoveVolumeOptions>)
                .await,
        )
    }

    async fn create_network(&self, spec: &NetworkSpec) -> RuntimeResult<String> {
        let response = self
            .docker
            .create_network(network_request(spec))
            .await
            .map_err(failed("create network"))?;
        Ok(response.id)
    }

    async fn inspect_network(&self, name: &str) -> RuntimeResult<Option<NetworkInfo>> {
        let found = optional(
            "inspect network",
            self.docker.inspect_network(name, None).await,
        )?;
        Ok(found.map(network_info))
    }

    async fn remove_network(&self, name: &str) -> RuntimeResult<()> {
        ignore_missing("remove network", self.docker.remove_network(name).await)
    }

    async fn create_container(&self, spec: &ContainerSpec) -> RuntimeResult<String> {
        let response = self
            .docker
            .create_container(
                Some(CreateContainerOptions {
                    name: Some(spec.name.clone()),
                    ..Default::default()
                }),
                container_body(spec),
            )
            .await
            .map_err(failed("create container"))?;
        Ok(response.id)
    }

    async fn start_container(&self, id: &str) -> RuntimeResult<()> {
        self.docker
            .start_container(id, None)
            .await
            .map_err(failed("start container"))
    }

    async fn inspect_container(&self, id: &str) -> RuntimeResult<Option<ContainerState>> {
        let found = optional(
            "inspect container",
            self.docker.inspect_container(id, None).await,
        )?;
        Ok(found.map(container_state))
    }

    async fn wait_container(&self, id: &str) -> RuntimeResult<i64> {
        let mut stream = self.docker.wait_container(id, None::<WaitContainerOptions>);
        match stream.next().await {
            Some(Ok(response)) => Ok(response.status_code),
            // Bollard reports a non-zero exit as an error.
            Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => Ok(code),
            Some(Err(error)) => Err(failed("wait container")(error)),
            None => Err(RuntimeError::Failed {
                operation: "wait container",
                message: "the engine closed the stream".into(),
            }),
        }
    }

    async fn remove_container(&self, id: &str) -> RuntimeResult<()> {
        // No graceful stop first. Everything removed here is disposable and its
        // evidence has already been collected, while a process that ignores
        // SIGTERM (such as the probe's `sleep`) would cost the full stop timeout.
        ignore_missing(
            "remove container",
            self.docker
                .remove_container(
                    id,
                    Some(RemoveContainerOptions {
                        force: true,
                        // Anonymous volumes only; named volumes are unaffected.
                        v: true,
                        link: false,
                    }),
                )
                .await,
        )
    }

    async fn logs(&self, id: &str, max_lines: u32, max_bytes: usize) -> RuntimeResult<String> {
        let mut stream = self.docker.logs(
            id,
            Some(LogsOptions {
                stdout: true,
                stderr: true,
                tail: max_lines.to_string(),
                ..Default::default()
            }),
        );
        // Keep the newest bytes: the cause of a failure is at the end.
        let mut tail: VecDeque<u8> = VecDeque::new();
        let mut truncated = false;
        while let Some(frame) = stream.next().await {
            tail.extend(frame.map_err(failed("read logs"))?.into_bytes());
            let excess = tail.len().saturating_sub(max_bytes);
            truncated |= excess > 0;
            tail.drain(..excess);
        }
        let text = String::from_utf8_lossy(tail.make_contiguous()).into_owned();
        Ok(if truncated {
            without_cut_line(&text)
        } else {
            text
        })
    }

    async fn memory_usage(&self, id: &str) -> RuntimeResult<Option<u64>> {
        let mut stream = self.docker.stats(
            id,
            Some(StatsOptions {
                stream: false,
                one_shot: true,
            }),
        );
        let Some(sample) = stream.next().await else {
            return Ok(None);
        };
        let Some(memory) = sample.map_err(failed("read stats"))?.memory_stats else {
            return Ok(None);
        };
        // Page cache is reclaimable and would make file-heavy apps look bloated.
        let cache = memory
            .stats
            .as_ref()
            .and_then(|s| s.get("inactive_file").copied())
            .unwrap_or(0);
        Ok(memory.usage.map(|u| u.saturating_sub(cache)))
    }

    async fn exec(&self, id: &str, request: ExecRequest) -> RuntimeResult<ExecOutput> {
        self.run_exec(id, request).await
    }

    async fn export_path(&self, id: &str, path: &str) -> RuntimeResult<ByteStream> {
        let stream = self.docker.download_from_container(
            id,
            Some(DownloadFromContainerOptions {
                path: path.to_owned(),
            }),
        );
        Ok(stream
            .map(|chunk| chunk.map_err(failed("export path")))
            .boxed())
    }

    async fn import_archive(&self, id: &str, directory: &str, tar: Vec<u8>) -> RuntimeResult<()> {
        self.docker
            .upload_to_container(
                id,
                Some(UploadToContainerOptions {
                    path: directory.to_owned(),
                    ..Default::default()
                }),
                bollard::body_full(tar.into()),
            )
            .await
            .map_err(failed("import archive"))
    }

    async fn owned_resources(&self, install: &InstallId) -> RuntimeResult<Vec<OwnedResource>> {
        let filters = [
            format!("{LABEL_MANAGED}=true"),
            format!("{LABEL_INSTALL}={install}"),
        ];
        let mut out = Vec::new();

        let containers = self
            .docker
            .list_containers(Some(ListContainersOptions {
                all: true,
                filters: label_filter(&filters),
                ..Default::default()
            }))
            .await
            .map_err(failed("list containers"))?;
        out.extend(containers.into_iter().filter_map(|c| {
            let name = c.names?.into_iter().next()?;
            Some(OwnedResource {
                kind: ResourceKind::Container,
                name: name.trim_start_matches('/').to_owned(),
                labels: c.labels.unwrap_or_default().into_iter().collect(),
            })
        }));

        let networks = self
            .docker
            .list_networks(Some(ListNetworksOptions {
                filters: label_filter(&filters),
            }))
            .await
            .map_err(failed("list networks"))?;
        out.extend(networks.into_iter().filter_map(|n| {
            Some(OwnedResource {
                kind: ResourceKind::Network,
                name: n.name?,
                labels: n.labels.unwrap_or_default().into_iter().collect(),
            })
        }));

        let volumes = self
            .docker
            .list_volumes(Some(ListVolumesOptions {
                filters: label_filter(&filters),
            }))
            .await
            .map_err(failed("list volumes"))?;
        out.extend(
            volumes
                .volumes
                .unwrap_or_default()
                .into_iter()
                .map(|v| OwnedResource {
                    kind: ResourceKind::Volume,
                    name: v.name,
                    labels: v.labels.into_iter().collect(),
                }),
        );
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::without_cut_line;

    #[test]
    fn audit_a_tail_cut_by_size_never_starts_mid_line() {
        // "password=hunter2secret" cut after "password=hun".
        let tail = "ter2secret\nnext line\n";
        assert_eq!(without_cut_line(tail), "next line\n");
        assert_eq!(without_cut_line("one enormous cut line"), "");
    }
}
