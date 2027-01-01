//! Preflight planning. Planning only reads; it allocates nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lifeboat_adapters::{AdapterMatch, Registry};
use lifeboat_config::Config;
use lifeboat_core::checks::{SecretHeader, VerificationPlan};
use lifeboat_core::deployment::{
    Deployment, EnvVar, Mount, MountKind, Service, ServiceRole, startup_order,
};
use lifeboat_core::image::ImageRef;
use lifeboat_core::policy::{
    Assessment, Issue, PolicyOptions, Severity, assess, forbidden_host_path,
};
use lifeboat_core::runtime::{ContainerRuntime, EngineInfo, ImageInfo};
use lifeboat_core::secret::{Redactor, Secret};
use lifeboat_core::verdict::Finding;
use lifeboat_verify::database::PostgresTarget;

use crate::EngineResult;
use crate::consistency::{CaptureFacts, classify};
use crate::upgrade::{self, UpgradePlan};

/// The oldest engine with the isolated bridge gateway mode.
pub const MIN_ENGINE_MAJOR: u64 = 28;

/// Host files that carry no application state and are simply not mounted.
const HOST_CLOCK_FILES: &[&str] = &["/etc/localtime", "/etc/timezone"];

/// An image as the rehearsal will run it.
#[derive(Debug, Clone)]
pub struct ImagePlan {
    /// What the user or Compose named.
    pub reference: String,
    /// Content-addressed ID, once the image is present locally.
    pub id: Option<String>,
    /// PostgreSQL major version the image declares, once resolved.
    pub postgres_major: Option<u64>,
}

/// One service in the rehearsal.
#[derive(Debug, Clone)]
pub struct PlannedService {
    /// The discovered service.
    pub service: Service,
    /// Current version.
    pub baseline: ImagePlan,
    /// Proposed version.
    pub candidate: ImagePlan,
    /// Environment added or replaced for the candidate.
    pub candidate_env: Vec<EnvVar>,
}

/// Where captured data comes from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceOrigin {
    /// A production named volume.
    Volume(String),
    /// A production host path.
    Bind(String),
}

impl SourceOrigin {
    /// Human-readable description.
    pub fn describe(&self) -> String {
        match self {
            Self::Volume(name) => format!("volume {name}"),
            Self::Bind(path) => format!("bind mount {path}"),
        }
    }
}

/// A use of a data source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consumer {
    /// Service.
    pub service: String,
    /// Container path.
    pub target: String,
    /// Read-only in production.
    pub read_only: bool,
}

/// One volume or bind path to capture, however many services share it.
#[derive(Debug, Clone)]
pub struct DataSource {
    /// Origin.
    pub origin: SourceOrigin,
    /// Mounts using it.
    pub consumers: Vec<Consumer>,
}

/// Everything a run will do.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Compose project.
    pub project: String,
    /// Included services keyed by name.
    pub services: BTreeMap<String, PlannedService>,
    /// Startup order of included services.
    pub order: Vec<String>,
    /// Data to capture.
    pub sources: Vec<DataSource>,
    /// Safety assessment.
    pub assessment: Assessment,
    /// Applied adapters.
    pub adapters: Vec<AdapterMatch>,
    /// What to verify.
    pub verification: VerificationPlan,
    /// Documented requirements that appear unmet.
    pub advisories: Vec<Finding>,
    /// Expected consistency, given what is running now.
    pub predicted_consistency: (lifeboat_config::Consistency, Vec<String>),
    /// Engine facts.
    pub engine: EngineInfo,
    /// Settings.
    pub config: Config,
    /// Scrubs every known secret.
    pub redactor: Redactor,
    /// Compose files the deployment was read from.
    pub compose_files: Vec<String>,
    /// The database upgraded by export and restore, for `lifeboat upgrade`.
    pub upgrade: Option<UpgradePlan>,
}

impl Plan {
    /// Upper bound of the memory one environment may use.
    pub fn memory_per_environment(&self) -> u64 {
        self.services.len() as u64 * self.config.resources.memory_mb_per_service * 1024 * 1024
    }

    /// PostgreSQL services in the rehearsal.
    pub fn databases(&self) -> impl Iterator<Item = &PlannedService> {
        self.services
            .values()
            .filter(|s| s.service.role == ServiceRole::Postgres)
    }

    /// Non-database services whose production container is running.
    pub fn running_writers(&self) -> Vec<String> {
        self.services
            .values()
            .filter(|s| s.service.role != ServiceRole::Postgres)
            .filter(|s| s.service.running.as_ref().is_some_and(|r| r.running))
            .map(|s| s.service.name.clone())
            .collect()
    }

    /// A stable fingerprint of what would run. A resume is refused when it
    /// differs, so that versions or configuration never change silently within a
    /// run. Environment values are hashed, never stored.
    pub fn fingerprint(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        let mut feed = |part: &str| {
            hasher.update(&(part.len() as u64).to_le_bytes());
            hasher.update(part.as_bytes());
        };
        feed(&self.project);
        if let Some(upgrade) = &self.upgrade {
            feed("upgrade");
            feed(&upgrade.service);
        }
        for (name, planned) in &self.services {
            feed(name);
            feed(planned.baseline.id.as_deref().unwrap_or(""));
            feed(planned.candidate.id.as_deref().unwrap_or(""));
            for env in planned
                .service
                .environment
                .iter()
                .chain(&planned.candidate_env)
            {
                feed(&env.name);
                feed(env.value.expose());
            }
            feed(&format!(
                "{:?}{:?}{:?}{:?}",
                planned.service.command,
                planned.service.entrypoint,
                planned.service.user,
                planned.service.mounts
            ));
        }
        hasher.finalize().to_hex().to_string()
    }
}

/// True for the mounts of a PostgreSQL service that must not be copied: its data
/// directory (restored logically) and first-boot scripts, which would create
/// objects that collide with the restore.
pub fn is_database_managed_mount(service: &Service, target: &str) -> bool {
    if service.role != ServiceRole::Postgres {
        return false;
    }
    let within = |root: &str| is_within(target, root);
    within("/var/lib/postgresql")
        || within("/bitnami/postgresql")
        || is_first_boot_mount(service, target)
        || service
            .env("PGDATA")
            .is_some_and(|p| within(p.trim_end_matches('/')))
}

/// True for PostgreSQL's first-boot script directory.
pub fn is_first_boot_mount(service: &Service, target: &str) -> bool {
    service.role == ServiceRole::Postgres && is_within(target, "/docker-entrypoint-initdb.d")
}

fn is_within(path: &str, root: &str) -> bool {
    let path = path.trim_end_matches('/');
    path == root || path.strip_prefix(root).is_some_and(|r| r.starts_with('/'))
}

/// Mounts that are not reproduced from production data.
pub fn mount_is_captured(
    service: &Service,
    mount: &Mount,
    skipped: &BTreeSet<String>,
) -> Option<SourceOrigin> {
    if skipped.contains(&format!("{}:{}", service.name, mount.target))
        || is_database_managed_mount(service, &mount.target)
    {
        return None;
    }
    match &mount.kind {
        MountKind::Volume(name) => Some(SourceOrigin::Volume(name.clone())),
        MountKind::Bind(path) if !HOST_CLOCK_FILES.contains(&path.as_str()) => {
            Some(SourceOrigin::Bind(path.clone()))
        }
        _ => None,
    }
}

fn blocker(code: &str, service: Option<&str>, message: String, remediation: &str) -> Issue {
    Issue {
        severity: Severity::Blocker,
        code: code.into(),
        service: service.map(str::to_owned),
        message,
        remediation: remediation.into(),
    }
}

/// Reads a host environment variable.
pub type HostEnv<'a> = dyn Fn(&str) -> Option<String> + Sync + 'a;

/// Builds a plan. Problems become assessment issues rather than errors, so the
/// user sees all of them at once.
pub async fn build_plan(
    runtime: &dyn ContainerRuntime,
    mut deployment: Deployment,
    mut config: Config,
    registry: &Registry,
    host_env: &HostEnv<'_>,
) -> EngineResult<Plan> {
    let engine = runtime.engine_info().await?;

    for (name, settings) in &config.services {
        if let Some(role) = settings.role
            && let Some(service) = deployment.services.get_mut(name)
        {
            service.role = role;
        }
    }

    let excluded = config.rehearsal.exclude_services.clone();
    let skipped = config.rehearsal.skip_mounts.clone();
    let mut assessment = assess(
        &deployment,
        &PolicyOptions {
            excluded_services: excluded.clone(),
            skipped_mounts: skipped.clone(),
        },
    );
    engine_issues(&engine, &mut assessment);

    let candidate_images = candidate_refs(&config, &deployment, &mut assessment);
    let candidate_env = candidate_environment(&config, &deployment, host_env, &mut assessment);
    let candidate_env_names = candidate_env
        .iter()
        .map(|(s, env)| (s.clone(), env.iter().map(|e| e.name.clone()).collect()))
        .collect();

    let resolution = lifeboat_adapters::resolve(
        registry,
        &deployment,
        &candidate_images,
        &candidate_env_names,
        &excluded,
        config.adapters.auto_detect,
        &config.adapters.enable,
    )?;

    let mut redactor = deployment.redactor();
    for env in candidate_env.values().flatten() {
        if lifeboat_core::secret::is_sensitive_name(&env.name) {
            redactor.add(env.value.expose());
        }
    }
    // Values read from the host are credentials by intent, whatever their names.
    for name in config.candidate.environment_from_host.values().flatten() {
        if let Some(value) = host_env(name) {
            redactor.add(value);
        }
    }

    let verification = merge_verification(&mut config, &resolution.plan, host_env, &mut assessment);
    for header in verification.http.iter().flat_map(|c| &c.secret_headers) {
        redactor.add(header.value.expose());
        // `Token abc` must also be scrubbed when only `abc` is echoed back.
        if let Some(last) = header.value.expose().split_whitespace().last() {
            redactor.add(last);
        }
    }
    check_targets(&verification, &deployment, &excluded, &mut assessment);

    let mut services = BTreeMap::new();
    for (name, service) in &deployment.services {
        if excluded.contains(name) {
            continue;
        }
        let Some(configured) = service.image.as_ref().map(ToString::to_string) else {
            continue; // Already reported as `no-image`.
        };
        let running_id = service.running.as_ref().map(|r| r.image_id.clone());
        if running_id.is_none() {
            assessment.push(Issue {
                severity: Severity::Warning,
                code: "no-production-container".into(),
                service: Some(name.clone()),
                message: format!(
                    "no production container exists; the baseline uses the tag {configured}, \
                     which may differ from what you last ran"
                ),
                remediation: "If the stack is running under another name, pass --project (see `docker compose ls`); otherwise create the container first for an exact baseline."
                    .into(),
            });
        }
        let candidate_reference = candidate_images
            .get(name)
            .map_or_else(|| configured.clone(), ToString::to_string);
        // An unchanged service must run the identical image on both sides, even
        // if the tag has moved since production was created.
        let candidate_id = if candidate_images.contains_key(name) {
            None
        } else {
            running_id.clone()
        };
        services.insert(
            name.clone(),
            PlannedService {
                service: service.clone(),
                baseline: ImagePlan {
                    reference: configured,
                    id: running_id,
                    postgres_major: None,
                },
                candidate: ImagePlan {
                    reference: candidate_reference,
                    id: candidate_id,
                    postgres_major: None,
                },
                candidate_env: candidate_env.get(name).cloned().unwrap_or_default(),
            },
        );
    }

    if candidate_images.is_empty() && candidate_env.values().all(Vec::is_empty) {
        assessment.push(Issue {
            severity: Severity::Warning,
            code: "no-change".into(),
            service: None,
            message: "no candidate image or environment change was given; the rehearsal \
                      compares the current version with itself"
                .into(),
            remediation: "Pass --candidate service=image.".into(),
        });
    }

    let order = startup_order(&deployment.services)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| services.contains_key(n))
        .collect();

    let sources = data_sources(&services, &skipped);
    symlink_issues(&sources, &mut assessment);
    volume_issues(runtime, &sources, &mut assessment).await?;
    engine_data_issues(&engine, &sources, &mut assessment);
    database_issues(&services, &mut assessment);
    let upgrade = config
        .rehearsal
        .upgrade
        .clone()
        .and_then(|service| upgrade::plan_upgrade(&service, &services, &mut assessment));
    // The old data is never touched by an upgrade, so there is nothing to
    // rehearse going back from.
    if upgrade.is_some() {
        config.rehearsal.rollback = lifeboat_config::RollbackMode::Off;
    }
    let predicted_consistency = {
        let writers = services
            .values()
            .filter(|s| s.service.role != ServiceRole::Postgres)
            .filter(|s| s.service.running.as_ref().is_some_and(|r| r.running))
            .map(|s| s.service.name.clone())
            .collect();
        classify(&CaptureFacts {
            databases: services
                .values()
                .filter(|s| s.service.role == ServiceRole::Postgres)
                .count(),
            file_sources: sources.len(),
            active_writers: writers,
        })
    };
    if predicted_consistency.0 < config.snapshot.require {
        assessment.push(blocker(
            "consistency-requirement",
            None,
            format!(
                "a capture now would be {}, but {} is required",
                predicted_consistency.0.as_str(),
                config.snapshot.require.as_str()
            ),
            "Stop the application services yourself (leave PostgreSQL running), or relax \
             `snapshot.require`. Lifeboat never stops production.",
        ));
    }

    Ok(Plan {
        project: deployment.project.clone(),
        services,
        order,
        sources,
        assessment,
        adapters: resolution.matches,
        verification,
        advisories: resolution.advisories,
        predicted_consistency,
        engine,
        config,
        redactor,
        compose_files: deployment.compose_files.clone(),
        upgrade,
    })
}

fn engine_issues(engine: &EngineInfo, assessment: &mut Assessment) {
    if engine.os != "linux" {
        assessment.push(blocker(
            "unsupported-engine-os",
            None,
            format!("the engine runs {:?}; only Linux is supported", engine.os),
            "Point DOCKER_HOST at a Linux engine.",
        ));
    }
    let major: Option<u64> = engine
        .version
        .split('.')
        .next()
        .and_then(|v| v.parse().ok());
    if major.is_none_or(|m| m < MIN_ENGINE_MAJOR) {
        assessment.push(blocker(
            "engine-too-old",
            None,
            format!(
                "Docker Engine {} cannot isolate rehearsal networks from the host",
                engine.version
            ),
            "Upgrade to Docker Engine 28.0 or newer.",
        ));
    }
}

fn candidate_refs(
    config: &Config,
    deployment: &Deployment,
    assessment: &mut Assessment,
) -> BTreeMap<String, ImageRef> {
    let mut out = BTreeMap::new();
    for (service, image) in &config.candidate.images {
        let included = deployment.services.contains_key(service)
            && !config.rehearsal.exclude_services.contains(service);
        match ImageRef::parse(image) {
            Ok(reference) if included => {
                out.insert(service.clone(), reference);
            }
            Ok(_) => assessment.push(blocker(
                "unknown-candidate-service",
                None,
                format!("candidate image names {service:?}, which is not a rehearsed service"),
                "Use a service name from the Compose file.",
            )),
            Err(error) => assessment.push(blocker(
                "invalid-candidate-image",
                Some(service),
                error.to_string(),
                "Use a `repository:tag` or `repository@sha256:...` reference.",
            )),
        }
    }
    out
}

fn candidate_environment(
    config: &Config,
    deployment: &Deployment,
    host_env: &HostEnv<'_>,
    assessment: &mut Assessment,
) -> BTreeMap<String, Vec<EnvVar>> {
    let mut out: BTreeMap<String, Vec<EnvVar>> = BTreeMap::new();
    for (service, variables) in &config.candidate.environment {
        out.entry(service.clone())
            .or_default()
            .extend(variables.iter().map(|(name, value)| EnvVar {
                name: name.clone(),
                value: Secret::new(value),
            }));
    }
    for (service, names) in &config.candidate.environment_from_host {
        for name in names {
            match host_env(name) {
                Some(value) => out.entry(service.clone()).or_default().push(EnvVar {
                    name: name.clone(),
                    value: Secret::new(value),
                }),
                None => assessment.push(blocker(
                    "missing-host-variable",
                    Some(service),
                    format!("environment variable {name} is not set for lifeboat"),
                    "Export it before running lifeboat.",
                )),
            }
        }
    }
    for service in out.keys() {
        if !deployment.services.contains_key(service) {
            assessment.push(blocker(
                "unknown-candidate-service",
                None,
                format!("candidate environment names unknown service {service:?}"),
                "Use a service name from the Compose file.",
            ));
        }
    }
    out
}

/// Combines adapter contributions with user configuration. A user check replaces
/// an adapter check with the same ID.
fn merge_verification(
    config: &mut Config,
    adapters: &VerificationPlan,
    host_env: &HostEnv<'_>,
    assessment: &mut Assessment,
) -> VerificationPlan {
    let mut plan = adapters.clone();
    for check in std::mem::take(&mut config.checks.http) {
        plan.http.retain(|c| c.id != check.id);
        plan.http.push(check);
    }
    for check in std::mem::take(&mut config.checks.sql) {
        plan.sql.retain(|c| c.id != check.id);
        plan.sql.push(check);
    }
    for check in &mut plan.http {
        for (header, variable) in &check.headers_from_env {
            match host_env(variable) {
                Some(value) if !value.chars().any(char::is_control) => {
                    check.secret_headers.push(SecretHeader {
                        name: header.clone(),
                        value: Secret::new(value),
                    });
                }
                _ => assessment.push(blocker(
                    "missing-host-variable",
                    Some(&check.service),
                    format!("check {:?} needs environment variable {variable}", check.id),
                    "Export it (without newlines) before running lifeboat.",
                )),
            }
        }
    }
    let extend = |target: &mut Vec<String>, extra: &[String]| {
        target.extend_from_slice(extra);
        target.sort();
        target.dedup();
    };
    extend(
        &mut plan.database.protected_tables,
        &config.database.protected_tables,
    );
    extend(&mut plan.files.protected, &config.files.protected);
    extend(&mut plan.files.ignored, &config.files.ignored);
    for (service, settings) in &config.services {
        plan.fatal_log_patterns
            .entry(service.clone())
            .or_default()
            .extend(settings.fatal_log_patterns.iter().cloned());
    }
    plan
}

fn check_targets(
    plan: &VerificationPlan,
    deployment: &Deployment,
    excluded: &BTreeSet<String>,
    assessment: &mut Assessment,
) {
    let included = |name: &str| {
        (!excluded.contains(name))
            .then(|| deployment.services.get(name))
            .flatten()
    };
    for check in &plan.http {
        if included(&check.service).is_none() {
            assessment.push(blocker(
                "check-unknown-service",
                None,
                format!(
                    "HTTP check {:?} targets unknown service {:?}",
                    check.id, check.service
                ),
                "Fix the service name or remove the check.",
            ));
        }
    }
    for check in &plan.sql {
        if included(&check.service).is_none_or(|s| s.role != ServiceRole::Postgres) {
            assessment.push(blocker(
                "check-not-postgres",
                None,
                format!(
                    "SQL check {:?} targets {:?}, which is not a rehearsed PostgreSQL service",
                    check.id, check.service
                ),
                "Point the check at a PostgreSQL service, or set the service's role.",
            ));
        }
    }
}

fn data_sources(
    services: &BTreeMap<String, PlannedService>,
    skipped: &BTreeSet<String>,
) -> Vec<DataSource> {
    let mut sources: BTreeMap<SourceOrigin, Vec<Consumer>> = BTreeMap::new();
    for planned in services.values() {
        for mount in &planned.service.mounts {
            if let Some(origin) = mount_is_captured(&planned.service, mount, skipped) {
                sources.entry(origin).or_default().push(Consumer {
                    service: planned.service.name.clone(),
                    target: mount.target.clone(),
                    read_only: mount.read_only,
                });
            }
        }
    }
    sources
        .into_iter()
        .map(|(origin, consumers)| DataSource { origin, consumers })
        .collect()
}

/// A lexically harmless bind source can be a symlink into a protected tree.
/// When the path is visible to this process (Lifeboat runs on the engine host),
/// the resolved target is checked as well.
fn symlink_issues(sources: &[DataSource], assessment: &mut Assessment) {
    for source in sources {
        let SourceOrigin::Bind(path) = &source.origin else {
            continue;
        };
        let Ok(resolved) = std::fs::canonicalize(Path::new(path)) else {
            continue;
        };
        let resolved = resolved.to_string_lossy();
        if resolved != path.as_str()
            && resolved.starts_with('/')
            && let Some(reason) = forbidden_host_path(&resolved)
        {
            assessment.push(blocker(
                "forbidden-bind-symlink",
                source.consumers.first().map(|c| c.service.as_str()),
                format!("bind source {path} resolves to {resolved}, which {reason}"),
                "Mount the real data directory, or skip this mount.",
            ));
        }
    }
}

/// Judges every production volume by what the engine says it is, not by what the
/// Compose file says.
///
/// A volume must already exist: mounting a missing one, even read-only, makes the
/// engine create it under the production name. And a "local" volume with driver
/// options can be any host directory or a network share.
async fn volume_issues(
    runtime: &dyn ContainerRuntime,
    sources: &[DataSource],
    assessment: &mut Assessment,
) -> EngineResult<()> {
    for source in sources {
        let SourceOrigin::Volume(name) = &source.origin else {
            continue;
        };
        let service = source.consumers.first().map(|c| c.service.as_str());
        match runtime.inspect_volume(name).await? {
            None => assessment.push(blocker(
                "volume-missing",
                service,
                format!("volume {name:?} does not exist, so there is nothing to copy"),
                "Start the production stack (check --project), or skip this mount with \
                 `rehearsal.skip_mounts`.",
            )),
            Some(volume) if volume.driver != "local" || !volume.options.is_empty() => {
                let reported = assessment.issues.iter().any(|i| {
                    i.code == "unsupported-volume-driver" && i.service.as_deref() == service
                });
                if !reported {
                    assessment.push(blocker(
                        "unsupported-volume-driver",
                        service,
                        format!(
                            "volume {name:?} uses a custom driver or driver options; it may be \
                             a host directory or a network share"
                        ),
                        "Skip this mount with `rehearsal.skip_mounts`.",
                    ));
                }
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The engine's data directory holds every volume on the host, wherever it has
/// been moved to.
fn engine_data_issues(engine: &EngineInfo, sources: &[DataSource], assessment: &mut Assessment) {
    let root = engine.data_root.trim_end_matches('/');
    if root.is_empty() {
        return;
    }
    for source in sources {
        let SourceOrigin::Bind(path) = &source.origin else {
            continue;
        };
        let resolved = std::fs::canonicalize(Path::new(path))
            .map_or_else(|_| path.clone(), |p| p.to_string_lossy().into_owned());
        let touches = [path.as_str(), resolved.as_str()]
            .iter()
            .any(|p| is_within(p, root) || is_within(root, p.trim_end_matches('/')));
        // Standard locations are already refused by the policy.
        if touches && forbidden_host_path(path).is_none() {
            assessment.push(blocker(
                "engine-data-bind",
                source.consumers.first().map(|c| c.service.as_str()),
                format!("bind mount {path} overlaps the engine's data directory {root}"),
                "Skip this mount with `rehearsal.skip_mounts`.",
            ));
        }
    }
}

fn database_issues(services: &BTreeMap<String, PlannedService>, assessment: &mut Assessment) {
    for (name, planned) in services {
        if planned.service.role == ServiceRole::Postgres {
            let target = PostgresTarget::from_service(&planned.service);
            // psql and pg_dump read such a value as a connection string, which
            // could point at another server.
            if target.database.contains('=')
                || target.database.contains("://")
                || target.database.starts_with('-')
                || target.user.starts_with('-')
            {
                assessment.push(blocker(
                    "unsafe-database-name",
                    Some(name),
                    "the database or user name cannot be passed safely to PostgreSQL tools".into(),
                    "Use a plain database and user name.",
                ));
            }
        }
        if planned.service.role == ServiceRole::Postgres
            && !planned.service.running.as_ref().is_some_and(|r| r.running)
        {
            assessment.push(blocker(
                "database-not-running",
                Some(name),
                "the production database must be running so that it can be exported".into(),
                "Check the project name (`docker compose ls`, then --project), or start the \
                 database. Lifeboat does not start production services.",
            ));
        }
    }
}

/// Resolves every image to a content ID, optionally pulling missing ones, and
/// verifies the architecture. Runs before any snapshot work.
pub async fn resolve_images(
    runtime: &dyn ContainerRuntime,
    plan: &mut Plan,
    pull: bool,
    extra: &[&str],
) -> EngineResult<Vec<ImageInfo>> {
    let architecture = plan.engine.architecture.clone();
    let mut issues = Vec::new();
    for (name, planned) in &mut plan.services {
        for image in [&mut planned.baseline, &mut planned.candidate] {
            // A pinned ID (from a production container) is looked up as is.
            let lookup = image.id.clone().unwrap_or_else(|| image.reference.clone());
            let mut found = runtime.inspect_image(&lookup).await?;
            if found.is_none() && pull && image.id.is_none() {
                runtime.pull_image(&lookup).await?;
                found = runtime.inspect_image(&lookup).await?;
            }
            match found {
                Some(info) if info.architecture != architecture => issues.push(blocker(
                    "architecture-mismatch",
                    Some(name),
                    format!(
                        "{} is built for {}, but the engine is {architecture}",
                        image.reference, info.architecture
                    ),
                    "Use a multi-platform or matching image.",
                )),
                Some(info) => {
                    image.postgres_major = info.postgres_major;
                    image.id = Some(info.id);
                }
                None => issues.push(Issue {
                    severity: if pull || image.id.is_some() {
                        Severity::Blocker
                    } else {
                        Severity::Info
                    },
                    code: "image-not-present".into(),
                    service: Some(name.clone()),
                    message: format!("image {} is not present locally", image.reference),
                    remediation: "`lifeboat check` pulls missing images before capturing.".into(),
                }),
            }
        }
    }
    let mut helpers = Vec::new();
    for reference in extra {
        let mut found = runtime.inspect_image(reference).await?;
        if found.is_none() && pull {
            runtime.pull_image(reference).await?;
            found = runtime.inspect_image(reference).await?;
        }
        helpers.extend(found);
    }
    issues.dedup();
    for issue in issues {
        plan.assessment.push(issue);
    }
    Ok(helpers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeRuntime, deployment};

    fn production_runtime() -> FakeRuntime {
        let runtime = FakeRuntime::default();
        for volume in crate::testing::PRODUCTION_VOLUMES {
            runtime.add_volume(volume, Default::default());
        }
        runtime
    }

    async fn plan_for(deployment: Deployment, config: &str) -> Plan {
        build_plan(
            &production_runtime(),
            deployment,
            lifeboat_config::parse(config).unwrap(),
            &Registry::builtin().unwrap(),
            &|_| None,
        )
        .await
        .unwrap()
    }

    fn codes(plan: &Plan) -> Vec<&str> {
        plan.assessment
            .blockers()
            .map(|i| i.code.as_str())
            .collect()
    }

    #[tokio::test]
    async fn database_data_is_never_copied_as_files() {
        let plan = plan_for(deployment(), "version = 1").await;
        assert!(plan.assessment.is_rehearsable(), "{:?}", plan.assessment);
        assert_eq!(
            plan.sources.iter().map(|s| &s.origin).collect::<Vec<_>>(),
            [&SourceOrigin::Volume("p_media".into())]
        );
        assert_eq!(plan.order, ["db", "web"]);
    }

    #[tokio::test]
    async fn unchanged_services_stay_pinned_to_the_running_image() {
        let plan = plan_for(
            deployment(),
            "version = 1\n[candidate.images]\nweb = 'example/web:2'",
        )
        .await;
        let db = &plan.services["db"];
        assert_eq!(db.candidate.id, db.baseline.id);
        assert!(db.candidate.id.is_some());
        assert_eq!(plan.services["web"].candidate.id, None);
    }

    #[tokio::test]
    async fn requiring_application_consistency_blocks_while_writers_run() {
        let plan = plan_for(
            deployment(),
            "version = 1\n[snapshot]\nrequire = 'application-consistent'",
        )
        .await;
        assert_eq!(codes(&plan), ["consistency-requirement"]);
    }

    #[tokio::test]
    async fn a_stopped_database_blocks_instead_of_being_started() {
        let mut d = deployment();
        d.services
            .get_mut("db")
            .unwrap()
            .running
            .as_mut()
            .unwrap()
            .running = false;
        let plan = plan_for(d, "version = 1").await;
        assert_eq!(codes(&plan), ["database-not-running"]);
    }

    #[tokio::test]
    async fn values_supplied_from_the_host_are_always_redacted() {
        // They are the documented way to pass new credentials, whatever the
        // variable happens to be called.
        let plan = build_plan(
            &FakeRuntime::default(),
            deployment(),
            lifeboat_config::parse(
                "version = 1\n[candidate.environment_from_host]\nweb = ['MAIL_RELAY']",
            )
            .unwrap(),
            &Registry::builtin().unwrap(),
            &|name| (name == "MAIL_RELAY").then(|| "relay-credential-91".to_owned()),
        )
        .await
        .unwrap();
        let log = plan
            .redactor
            .redact("connecting to relay-credential-91 now");
        assert!(!log.contains("relay-credential-91"), "{log}");
    }

    async fn plan_with(runtime: &FakeRuntime) -> Plan {
        build_plan(
            runtime,
            deployment(),
            lifeboat_config::parse("version = 1").unwrap(),
            &Registry::builtin().unwrap(),
            &|_| None,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn audit_a_missing_production_volume_blocks_instead_of_being_created() {
        // Proven on Docker: mounting a missing volume, even read-only, creates it.
        let runtime = FakeRuntime::default();
        runtime.add_volume("p_pgdata", Default::default());
        let plan = plan_with(&runtime).await;
        assert_eq!(codes(&plan), ["volume-missing"]);
    }

    #[tokio::test]
    async fn audit_a_volume_that_is_really_a_host_path_blocks() {
        // Created outside Compose, so the Compose model shows a plain volume.
        let runtime = production_runtime();
        runtime.state().volume_options.insert(
            "p_media".into(),
            [
                ("o".to_owned(), "bind".to_owned()),
                ("device".to_owned(), "/".to_owned()),
            ]
            .into(),
        );
        let plan = plan_with(&runtime).await;
        assert_eq!(codes(&plan), ["unsupported-volume-driver"]);
    }

    #[tokio::test]
    async fn audit_binds_touching_the_engine_data_directory_block() {
        let runtime = FakeRuntime {
            data_root: "/mnt/disk/docker".into(),
            ..production_runtime()
        };
        for source in ["/mnt/disk/docker/volumes", "/mnt/disk"] {
            let mut d = deployment();
            d.services.get_mut("web").unwrap().mounts.push(Mount {
                kind: MountKind::Bind(source.into()),
                target: "/extra".into(),
                read_only: true,
            });
            let plan = build_plan(
                &runtime,
                d,
                lifeboat_config::parse("version = 1").unwrap(),
                &Registry::builtin().unwrap(),
                &|_| None,
            )
            .await
            .unwrap();
            assert_eq!(codes(&plan), ["engine-data-bind"], "{source}");
        }
    }

    #[tokio::test]
    async fn audit_a_database_name_that_is_a_connection_string_blocks() {
        // psql would read it as a connection string, possibly to another host.
        let mut d = deployment();
        d.services.get_mut("db").unwrap().environment.push(EnvVar {
            name: "POSTGRES_DB".into(),
            value: Secret::new("host=elsewhere dbname=x"),
        });
        let plan = plan_for(d, "version = 1").await;
        assert_eq!(codes(&plan), ["unsafe-database-name"]);
    }

    #[tokio::test]
    async fn old_engines_are_refused() {
        let runtime = FakeRuntime {
            engine_version: "27.5.1".into(),
            ..production_runtime()
        };
        let plan = build_plan(
            &runtime,
            deployment(),
            lifeboat_config::parse("version = 1").unwrap(),
            &Registry::builtin().unwrap(),
            &|_| None,
        )
        .await
        .unwrap();
        assert_eq!(codes(&plan), ["engine-too-old"]);
    }

    #[tokio::test]
    async fn the_fingerprint_changes_with_secrets_without_containing_them() {
        let mut changed = deployment();
        changed.services.get_mut("web").unwrap().environment[0].value =
            Secret::new("another-secret");
        let a = plan_for(deployment(), "version = 1").await;
        let b = plan_for(changed, "version = 1").await;
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert!(!a.fingerprint().contains("secret"));
    }

    async fn upgrade_plan(deployment: Deployment, extra: &str) -> Plan {
        let mut config = lifeboat_config::parse(&format!("version = 1\n{extra}")).unwrap();
        config.rehearsal.upgrade = Some("db".into());
        build_plan(
            &production_runtime(),
            deployment,
            config,
            &Registry::builtin().unwrap(),
            &|_| None,
        )
        .await
        .unwrap()
    }

    const TO_18: &str = "[candidate.images]\ndb = 'postgres:18'";

    #[tokio::test]
    async fn an_upgrade_records_the_data_mount_and_turns_rollback_off() {
        let plan = upgrade_plan(
            deployment(),
            &format!("[rehearsal]\nrollback = 'require'\n{TO_18}"),
        )
        .await;
        assert!(plan.assessment.is_rehearsable(), "{:?}", plan.assessment);
        assert_eq!(
            plan.upgrade.as_ref().map(|u| u.data_target.as_str()),
            Some("/var/lib/postgresql/data")
        );
        assert!(!plan.config.rehearsal.rollback.is_enabled());
        let ordinary = plan_for(deployment(), &format!("version = 1\n{TO_18}")).await;
        assert_ne!(plan.fingerprint(), ordinary.fingerprint());
    }

    #[tokio::test]
    async fn an_upgrade_that_cannot_be_scripted_is_refused() {
        let mut anonymous = deployment();
        anonymous.services.get_mut("db").unwrap().mounts[0].kind = MountKind::AnonymousVolume;
        assert_eq!(
            codes(&upgrade_plan(anonymous, TO_18).await),
            ["upgrade-data-mount"]
        );

        let mut none = deployment();
        none.services.get_mut("db").unwrap().mounts.clear();
        assert_eq!(
            codes(&upgrade_plan(none, TO_18).await),
            ["upgrade-data-mount"]
        );

        let mut shared = deployment();
        shared.services.get_mut("web").unwrap().mounts[0].kind =
            MountKind::Volume("p_pgdata".into());
        assert!(codes(&upgrade_plan(shared, TO_18).await).contains(&"upgrade-data-shared"));

        assert!(codes(&upgrade_plan(deployment(), "").await).contains(&"upgrade-same-image"));
        assert!(
            codes(
                &upgrade_plan(
                    deployment(),
                    &format!("{TO_18}\n[candidate.environment.web]\nMODE = 'new'")
                )
                .await
            )
            .contains(&"upgrade-environment-change")
        );
    }

    #[tokio::test]
    async fn only_postgresql_can_be_upgraded() {
        let mut config = lifeboat_config::parse("version = 1").unwrap();
        config.rehearsal.upgrade = Some("web".into());
        let plan = build_plan(
            &production_runtime(),
            deployment(),
            config,
            &Registry::builtin().unwrap(),
            &|_| None,
        )
        .await
        .unwrap();
        assert_eq!(codes(&plan), ["upgrade-not-postgres"]);
        assert!(plan.upgrade.is_none());
    }
}
