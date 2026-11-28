//! Pure conversions between port types and Engine API models.

use std::collections::HashMap;

use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerStateStatusEnum, EndpointSettings,
    HealthConfig, HealthStatusEnum, HostConfig, HostConfigLogConfig, Mount, MountType,
    MountVolumeOptions, NetworkCreateRequest, NetworkInspect, NetworkingConfig, RestartPolicy,
    RestartPolicyNameEnum,
};
use lifeboat_core::runtime::{
    ContainerSpec, ContainerState, ContainerStatus, HealthState, NetworkInfo, NetworkSpec,
};

/// Bridge options that give an internal network no address on the host. A plain
/// `--internal` network still lets containers reach host services through the
/// bridge gateway; see docs/ARCHITECTURE.md.
pub const GATEWAY_ISOLATED_OPTIONS: [(&str, &str); 2] = [
    ("com.docker.network.bridge.gateway_mode_ipv4", "isolated"),
    ("com.docker.network.bridge.gateway_mode_ipv6", "isolated"),
];

pub(crate) fn network_request(spec: &NetworkSpec) -> NetworkCreateRequest {
    NetworkCreateRequest {
        name: spec.name.clone(),
        driver: Some("bridge".into()),
        internal: Some(true),
        attachable: Some(false),
        enable_ipv6: Some(false),
        options: Some(
            GATEWAY_ISOLATED_OPTIONS
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        ),
        labels: Some(spec.labels.clone().into_iter().collect()),
        ..Default::default()
    }
}

pub(crate) fn network_info(network: NetworkInspect) -> NetworkInfo {
    NetworkInfo {
        id: network.id.unwrap_or_default(),
        internal: network.internal.unwrap_or(false),
        ipv6: network.enable_ipv6.unwrap_or(false),
        gateways: network
            .ipam
            .and_then(|ipam| ipam.config)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| c.gateway)
            .filter(|g| !g.is_empty())
            .collect(),
        options: network.options.unwrap_or_default().into_iter().collect(),
        labels: network.labels.unwrap_or_default().into_iter().collect(),
    }
}

pub(crate) fn container_body(spec: &ContainerSpec) -> ContainerCreateBody {
    let mut mounts: Vec<Mount> = spec
        .volumes
        .iter()
        .map(|v| Mount {
            typ: Some(MountType::VOLUME),
            source: Some(v.volume.clone()),
            target: Some(v.target.clone()),
            read_only: Some(v.read_only),
            volume_options: Some(MountVolumeOptions {
                // Never let image content leak into a captured or cloned volume.
                no_copy: Some(!v.seed_from_image),
                subpath: v.subpath.clone(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .collect();
    mounts.extend(spec.capture_sources.iter().map(|source| Mount {
        typ: Some(MountType::BIND),
        source: Some(source.host_path.clone()),
        target: Some(source.target.clone()),
        read_only: Some(true),
        ..Default::default()
    }));

    let host_config = HostConfig {
        mounts: Some(mounts),
        network_mode: Some(spec.network.clone().unwrap_or_else(|| "none".into())),
        memory: positive(spec.memory_bytes),
        // Equal to `memory`: no swap, so limits mean what they say.
        memory_swap: positive(spec.memory_bytes),
        nano_cpus: positive(spec.nano_cpus),
        pids_limit: (spec.pids_limit > 0).then_some(spec.pids_limit),
        privileged: Some(false),
        publish_all_ports: Some(false),
        readonly_rootfs: Some(spec.read_only_rootfs),
        cap_add: Some(spec.cap_add.clone()),
        cap_drop: Some(spec.cap_drop.clone()),
        security_opt: Some(vec!["no-new-privileges:true".into()]),
        tmpfs: Some(
            spec.tmpfs
                .iter()
                .map(|entry| {
                    let (path, options) = entry.split_once(':').unwrap_or((entry, ""));
                    (path.to_owned(), options.to_owned())
                })
                .collect(),
        ),
        shm_size: spec.shm_size,
        restart_policy: Some(if spec.restart_max_retries == 0 {
            RestartPolicy {
                name: Some(RestartPolicyNameEnum::NO),
                maximum_retry_count: None,
            }
        } else {
            RestartPolicy {
                name: Some(RestartPolicyNameEnum::ON_FAILURE),
                maximum_retry_count: Some(i64::from(spec.restart_max_retries)),
            }
        }),
        log_config: Some(HostConfigLogConfig {
            typ: Some("json-file".into()),
            config: Some(HashMap::from([
                ("max-size".into(), "10m".into()),
                ("max-file".into(), "2".into()),
            ])),
        }),
        ..Default::default()
    };

    let healthcheck = spec.healthcheck.as_ref().map(|h| HealthConfig {
        test: if h.disabled {
            Some(vec!["NONE".into()])
        } else {
            (!h.test.is_empty()).then(|| h.test.clone())
        },
        interval: h.interval_ns,
        timeout: h.timeout_ns,
        start_period: h.start_period_ns,
        retries: h.retries,
        start_interval: None,
    });

    let networking_config = spec.network.as_ref().map(|network| NetworkingConfig {
        endpoints_config: Some(HashMap::from([(
            network.clone(),
            EndpointSettings {
                aliases: Some(spec.aliases.clone()),
                ..Default::default()
            },
        )])),
    });

    ContainerCreateBody {
        image: Some(spec.image.clone()),
        env: Some(
            spec.env
                .iter()
                .map(|(k, v)| format!("{k}={}", v.expose()))
                .collect(),
        ),
        cmd: spec.command.clone(),
        entrypoint: spec.entrypoint.clone(),
        user: spec.user.clone(),
        working_dir: spec.working_dir.clone(),
        healthcheck,
        labels: Some(spec.labels.clone().into_iter().collect()),
        host_config: Some(host_config),
        networking_config,
        ..Default::default()
    }
}

fn positive(value: u64) -> Option<i64> {
    (value > 0).then(|| i64::try_from(value).unwrap_or(i64::MAX))
}

pub(crate) fn container_state(inspect: ContainerInspectResponse) -> ContainerState {
    let restart_count = inspect.restart_count.unwrap_or(0).max(0).unsigned_abs();
    let labels = inspect
        .config
        .and_then(|c| c.labels)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let state = inspect.state.unwrap_or_default();
    ContainerState {
        status: match state.status {
            Some(ContainerStateStatusEnum::CREATED) => ContainerStatus::Created,
            Some(ContainerStateStatusEnum::RUNNING) => ContainerStatus::Running,
            Some(ContainerStateStatusEnum::RESTARTING) => ContainerStatus::Restarting,
            Some(ContainerStateStatusEnum::EXITED) => ContainerStatus::Exited,
            _ => ContainerStatus::Other,
        },
        health: state.health.and_then(|h| h.status).and_then(|s| match s {
            HealthStatusEnum::STARTING => Some(HealthState::Starting),
            HealthStatusEnum::HEALTHY => Some(HealthState::Healthy),
            HealthStatusEnum::UNHEALTHY => Some(HealthState::Unhealthy),
            _ => None,
        }),
        exit_code: state.exit_code.unwrap_or(0),
        restart_count,
        oom_killed: state.oom_killed.unwrap_or(false),
        labels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_tmpfs_options_are_not_part_of_the_path() {
        let spec = ContainerSpec {
            tmpfs: vec!["/run:size=1m,mode=755".into(), "/tmp".into()],
            ..ContainerSpec::default()
        };
        let tmpfs = container_body(&spec).host_config.unwrap().tmpfs.unwrap();
        assert_eq!(tmpfs["/run"], "size=1m,mode=755");
        assert_eq!(tmpfs["/tmp"], "");
    }
}
