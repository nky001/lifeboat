//! Converting resolved Compose JSON into the domain model.

use std::collections::{BTreeMap, BTreeSet};

use lifeboat_core::deployment::{
    Dependency, DependencyCondition, Deployment, EnvVar, HealthcheckSpec, Mount, MountKind,
    PublishedPort, Service, ServiceRole, VolumeDecl,
};
use lifeboat_core::image::ImageRef;
use lifeboat_core::secret::Secret;
use serde_json::{Map, Value};

use crate::{DiscoveryError, duration};

/// Service keys that are interpreted below.
const INTERPRETED: &[&str] = &[
    "image",
    "build",
    "environment",
    "command",
    "entrypoint",
    "user",
    "working_dir",
    "volumes",
    "secrets",
    "configs",
    "depends_on",
    "healthcheck",
    "ports",
    "privileged",
    "cap_add",
    "devices",
    "device_cgroup_rules",
    "gpus",
    "deploy",
    "network_mode",
    "pid",
    "ipc",
    "userns_mode",
    "uts",
    "security_opt",
    "extra_hosts",
    "sysctls",
    "volumes_from",
    "runtime",
    "cgroup_parent",
    "shm_size",
    "tmpfs",
    "networks",
    "container_name",
    "hostname",
];

/// Service keys with no effect on what a rehearsal verifies.
const BENIGN: &[&str] = &[
    "annotations",
    "cap_drop",
    "cpu_shares",
    "cpus",
    "env_file",
    "expose",
    "init",
    "labels",
    "logging",
    "mem_limit",
    "mem_reservation",
    "memswap_limit",
    "pids_limit",
    "platform",
    "profiles",
    "pull_policy",
    "restart",
    "stdin_open",
    "stop_grace_period",
    "stop_signal",
    "tty",
    "develop",
];

/// Parses `docker compose config --format json` output.
pub fn parse_compose_config(json: &str) -> Result<Deployment, DiscoveryError> {
    // The parse error can quote the input, which contains secrets.
    let root: Value = serde_json::from_str(json)
        .map_err(|e| unexpected(format!("invalid JSON at line {}", e.line())))?;
    let project = root
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| unexpected("missing project name"))?
        .to_owned();

    let mut deployment = Deployment {
        project,
        ..Deployment::default()
    };

    for (key, volume) in object(&root, "volumes") {
        deployment.volumes.insert(
            key.clone(),
            VolumeDecl {
                engine_name: string(volume, "name").unwrap_or_else(|| key.clone()),
                external: truthy(volume.get("external")),
                driver: string(volume, "driver").unwrap_or_else(|| "local".into()),
                driver_opts: object(volume, "driver_opts")
                    .map(|(k, v)| (k.clone(), scalar(v)))
                    .collect(),
            },
        );
    }

    let secret_files = file_sources(&root, "secrets");
    let config_files = file_sources(&root, "configs");

    for (name, body) in object(&root, "services") {
        let body = body
            .as_object()
            .ok_or_else(|| unexpected(format!("service {name} is not an object")))?;
        let mut service = parse_service(name, body, &deployment.volumes)?;
        for (key, sources, default_dir) in [
            ("secrets", &secret_files, "/run/secrets/"),
            ("configs", &config_files, "/"),
        ] {
            for entry in array(body.get(key)) {
                let source = string(entry, "source").unwrap_or_else(|| scalar(entry));
                match sources.get(&source) {
                    Some(path) => {
                        let target = match string(entry, "target") {
                            Some(t) if t.starts_with('/') => t,
                            Some(t) => format!("{default_dir}{t}"),
                            None => format!("{default_dir}{source}"),
                        };
                        service.injected_mounts.insert(target.clone());
                        service.mounts.push(Mount {
                            kind: MountKind::Bind(path.clone()),
                            target,
                            read_only: true,
                        });
                    }
                    None => deployment
                        .unrecognized
                        .push(format!("{name}.{key}.{source} (not file-based)")),
                }
            }
        }
        for key in body.keys() {
            let known = INTERPRETED.contains(&key.as_str()) || BENIGN.contains(&key.as_str());
            if !known && !key.starts_with("x-") {
                deployment.unrecognized.push(format!("{name}.{key}"));
            }
        }
        deployment.services.insert(name.clone(), service);
    }

    if deployment.services.is_empty() {
        return Err(unexpected("the project has no services"));
    }
    Ok(deployment)
}

fn parse_service(
    name: &str,
    body: &Map<String, Value>,
    volumes: &BTreeMap<String, VolumeDecl>,
) -> Result<Service, DiscoveryError> {
    let value = Value::Object(body.clone());
    let image = match string(&value, "image") {
        Some(text) => {
            Some(ImageRef::parse(&text).map_err(|e| unexpected(format!("service {name}: {e}")))?)
        }
        None => None,
    };

    let environment = object(&value, "environment")
        // A null value means "not set on this host", which leaves the variable
        // undefined in the container.
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| EnvVar {
            name: k.clone(),
            value: Secret::new(unescape(&scalar(v))),
        })
        .collect();

    let mut mounts = Vec::new();
    for entry in array(body.get("volumes")) {
        let target = string(entry, "target")
            .ok_or_else(|| unexpected(format!("service {name}: volume without target")))?;
        let source = string(entry, "source").filter(|s| !s.is_empty());
        let kind = match (string(entry, "type").as_deref(), source) {
            (Some("volume"), Some(source)) => MountKind::Volume(
                volumes
                    .get(&source)
                    .map_or(source.clone(), |v| v.engine_name.clone()),
            ),
            (Some("volume"), None) => MountKind::AnonymousVolume,
            (Some("bind"), Some(source)) => MountKind::Bind(unescape(&source)),
            (Some("tmpfs"), _) => MountKind::Tmpfs,
            (other, _) => MountKind::Other(other.unwrap_or("unknown").to_owned()),
        };
        mounts.push(Mount {
            kind,
            target,
            read_only: truthy(entry.get("read_only")),
        });
    }

    let depends_on = object(&value, "depends_on")
        .map(|(service, spec)| Dependency {
            service: service.clone(),
            condition: match string(spec, "condition").as_deref() {
                Some("service_healthy") => DependencyCondition::Healthy,
                Some("service_completed_successfully") => {
                    DependencyCondition::CompletedSuccessfully
                }
                _ => DependencyCondition::Started,
            },
        })
        .collect();

    let healthcheck = body.get("healthcheck").map(|h| HealthcheckSpec {
        test: argv(h.get("test")).unwrap_or_default(),
        interval_ns: duration_field(h, "interval"),
        timeout_ns: duration_field(h, "timeout"),
        start_period_ns: duration_field(h, "start_period"),
        retries: h.get("retries").and_then(Value::as_i64),
        disabled: truthy(h.get("disable")),
    });

    let ports = array(body.get("ports"))
        .filter_map(|p| {
            let target = u16::try_from(p.get("target")?.as_u64()?).ok()?;
            Some(PublishedPort {
                published: p.get("published").map(scalar),
                target,
            })
        })
        .collect();

    let mut devices: Vec<String> = array(body.get("devices"))
        .map(|d| string(d, "source").unwrap_or_else(|| scalar(d)))
        .collect();
    devices.extend(array(body.get("device_cgroup_rules")).map(scalar));
    if body.contains_key("gpus") {
        devices.push("gpus".into());
    }
    let reserved_devices = value
        .pointer("/deploy/resources/reservations/devices")
        .is_some_and(|d| d.as_array().is_some_and(|a| !a.is_empty()));
    if reserved_devices {
        devices.push("deploy.resources.reservations.devices".into());
    }

    let mut aliases: Vec<String> = ["container_name", "hostname"]
        .iter()
        .filter_map(|k| string(&value, k))
        .collect();
    for (_, network) in object(&value, "networks") {
        aliases.extend(string_list(network.get("aliases")).unwrap_or_default());
    }
    aliases.retain(|a| a != name);
    aliases.sort();
    aliases.dedup();

    let role = image.as_ref().map_or(ServiceRole::Application, detect_role);

    Ok(Service {
        name: name.to_owned(),
        image,
        has_build: body.contains_key("build"),
        role,
        environment,
        command: argv(body.get("command")),
        entrypoint: argv(body.get("entrypoint")),
        user: string(&value, "user").map(|v| unescape(&v)),
        working_dir: string(&value, "working_dir").map(|v| unescape(&v)),
        mounts,
        injected_mounts: BTreeSet::new(),
        depends_on,
        healthcheck,
        ports,
        privileged: truthy(body.get("privileged")),
        cap_add: string_list(body.get("cap_add")).unwrap_or_default(),
        devices,
        network_mode: string(&value, "network_mode"),
        pid_mode: string(&value, "pid"),
        ipc_mode: string(&value, "ipc"),
        userns_mode: string(&value, "userns_mode"),
        uts_mode: string(&value, "uts"),
        security_opt: string_list(body.get("security_opt")).unwrap_or_default(),
        extra_hosts: list_or_keys(body.get("extra_hosts")),
        sysctls: list_or_keys(body.get("sysctls")),
        volumes_from: string_list(body.get("volumes_from")).unwrap_or_default(),
        runtime: string(&value, "runtime"),
        cgroup_parent: string(&value, "cgroup_parent"),
        shm_size: body.get("shm_size").and_then(|v| scalar(v).parse().ok()),
        tmpfs: string_list(body.get("tmpfs")).unwrap_or_default(),
        aliases,
        running: None,
    })
}

/// Classifies a service by its image repository.
fn detect_role(image: &ImageRef) -> ServiceRole {
    let repo = image.normalized_repository();
    let base = repo.rsplit('/').next().unwrap_or(repo);
    const POSTGRES_REPOS: &[&str] = &[
        "postgres",
        "postgis/postgis",
        "pgvector/pgvector",
        "bitnami/postgresql",
        "timescale/timescaledb",
        "ghcr.io/immich-app/postgres",
        "tensorchord/pgvecto-rs",
    ];
    const OTHER_DATABASES: &[&str] = &[
        "mysql",
        "mariadb",
        "mongo",
        "percona",
        "couchdb",
        "influxdb",
        "clickhouse-server",
        "cockroach",
    ];
    if POSTGRES_REPOS.contains(&repo) || base == "postgres" || base == "postgresql" {
        ServiceRole::Postgres
    } else if OTHER_DATABASES.contains(&base) {
        ServiceRole::UnsupportedDatabase
    } else {
        ServiceRole::Application
    }
}

fn unexpected(message: impl Into<String>) -> DiscoveryError {
    DiscoveryError::UnexpectedModel(message.into())
}

/// `docker compose config` escapes `$` as `$$` so its output can be re-read.
fn unescape(value: &str) -> String {
    value.replace("$$", "$")
}

fn object<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    value
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

fn array(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    match value? {
        Value::Array(items) => Some(items.iter().map(scalar).collect()),
        Value::String(s) => Some(vec![s.clone()]),
        _ => None,
    }
}

fn list_or_keys(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        other => string_list(other).unwrap_or_default(),
    }
}

/// `command` and `entrypoint`: `null` means "use the image default", while an
/// empty list clears it.
fn argv(value: Option<&Value>) -> Option<Vec<String>> {
    string_list(value).map(|args| args.iter().map(|a| unescape(a)).collect())
}

fn duration_field(value: &Value, key: &str) -> Option<i64> {
    duration::parse_ns(value.get(key)?.as_str()?)
}

fn file_sources(root: &Value, key: &str) -> BTreeMap<String, String> {
    object(root, key)
        .filter_map(|(name, body)| Some((name.clone(), string(body, "file")?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from Docker Compose v5.8.1; see tests/fixtures/shapes.
    const SHAPES: &str = include_str!("../tests/fixtures/shapes.config.json");

    #[test]
    fn parses_real_compose_output() {
        let d = parse_compose_config(SHAPES).unwrap();
        assert_eq!(d.project, "shapes");
        let db = &d.services["db"];
        assert_eq!(db.role, ServiceRole::Postgres);
        // The Compose file says `pa$$word`, which means a single dollar.
        assert_eq!(db.env("POSTGRES_PASSWORD"), Some("pa$word-with-dollar"));
        assert_eq!(db.aliases, ["legacy-db-name"]);
        let health = db.healthcheck.as_ref().unwrap();
        assert_eq!(health.timeout_ns, Some(90_000_000_000));
        assert_eq!(health.start_period_ns, Some(500_000_000));
        assert_eq!(db.mounts[0].kind, MountKind::Volume("shapes_pgdata".into()));

        let web = &d.services["web"];
        assert_eq!(web.command.as_deref().unwrap()[2], "echo $HOME");
        assert_eq!(web.entrypoint, None);
        assert_eq!(web.env("DBHOST"), Some("db"));
        assert_eq!(web.env("UNSET_VALUE"), None);
        assert_eq!(web.depends_on[0].condition, DependencyCondition::Healthy);
        assert_eq!(web.cap_add, ["NET_ADMIN"]);
        assert_eq!(web.devices, ["/dev/ttyUSB0"]);
        assert_eq!(web.shm_size, Some(134_217_728));
        assert_eq!(web.tmpfs, ["/tmp/scratch"]);
        assert_eq!(web.extra_hosts, ["mail.internal=10.0.0.5"]);
        assert_eq!(web.aliases, ["frontend"]);
        assert_eq!(web.ports.len(), 2);
        assert!(
            web.mounts
                .iter()
                .any(|m| m.kind == MountKind::AnonymousVolume)
        );
        let secret = web
            .mounts
            .iter()
            .find(|m| m.target == "/run/secrets/api_key")
            .unwrap();
        assert!(secret.read_only);
        assert!(matches!(&secret.kind, MountKind::Bind(p) if p.ends_with("api_key.txt")));
        assert_eq!(d.unrecognized, ["web.ulimits"]);
    }

    #[test]
    fn audit_dollar_escaping_is_undone_everywhere_it_is_applied() {
        let json = r#"{"name":"p","services":{"db":{"image":"postgres:16",
            "healthcheck":{"test":["CMD-SHELL","pg_isready -U $$POSTGRES_USER"]},
            "user":"$$UID","working_dir":"/srv/$$HOME"}}}"#;
        let d = parse_compose_config(json).unwrap();
        let db = &d.services["db"];
        assert_eq!(
            db.healthcheck.as_ref().unwrap().test[1],
            "pg_isready -U $POSTGRES_USER"
        );
        assert_eq!(db.user.as_deref(), Some("$UID"));
        assert_eq!(db.working_dir.as_deref(), Some("/srv/$HOME"));
    }

    #[test]
    fn parse_errors_never_echo_the_input() {
        let error = parse_compose_config("{\"password\": \"topsecret\" oops")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("topsecret"), "{error}");
    }

    #[test]
    fn roles_are_derived_from_repositories() {
        let role = |s: &str| detect_role(&ImageRef::parse(s).unwrap());
        assert_eq!(role("docker.io/library/postgres:16"), ServiceRole::Postgres);
        assert_eq!(
            role("ghcr.io/immich-app/postgres:14-vectorchord0.4.3"),
            ServiceRole::Postgres
        );
        assert_eq!(role("mariadb:11"), ServiceRole::UnsupportedDatabase);
        assert_eq!(role("dpage/pgadmin4:9"), ServiceRole::Application);
    }
}
