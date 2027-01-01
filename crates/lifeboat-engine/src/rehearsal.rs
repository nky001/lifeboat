//! Starting one rehearsal environment from the captured baseline.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use lifeboat_core::deployment::{DependencyCondition, MountKind, ServiceRole};
use lifeboat_core::evidence::{FileManifest, Side};
use lifeboat_core::runtime::{
    ContainerSpec, ContainerState, ContainerStatus, ExecInput, ExecRequest, HealthState,
    VolumeMount,
};
use lifeboat_verify::database::PostgresTarget;
use lifeboat_verify::infrastructure::{Readiness, is_one_shot, readiness};

use crate::isolation::{self, IsolatedNetwork};
use crate::plan::{Plan, PlannedService, is_database_managed_mount, is_first_boot_mount};
use crate::provision::Provisioner;
use crate::snapshot::{self, Snapshot};
use crate::upgrade::procedure;
use crate::{EngineError, EngineResult};

const POLL: Duration = Duration::from_secs(1);
/// How long a health check may report unhealthy before giving up.
const UNHEALTHY_GRACE: Duration = Duration::from_secs(60);
const RESTORE_TIMEOUT: Duration = Duration::from_secs(6 * 3600);
/// Restarts allowed so that start-up races can resolve; any restart is still
/// reported by the stability check.
const MAX_RESTARTS: u32 = 3;

/// Capabilities no rehearsal workload gets, on top of Docker's defaults.
const DROPPED_CAPABILITIES: &[&str] = &["NET_RAW", "MKNOD", "AUDIT_WRITE"];

/// Content IDs of Lifeboat's own images.
#[derive(Debug, Clone)]
pub(crate) struct ToolImages {
    pub(crate) helper: String,
    pub(crate) probe: String,
}

/// A prepared (and possibly started) environment.
#[derive(Debug)]
pub(crate) struct Environment {
    pub(crate) side: Side,
    pub(crate) network: IsolatedNetwork,
    /// Snapshot volume name -> clone volume name.
    clones: BTreeMap<String, String>,
    /// Service -> container name, for containers that were created.
    pub(crate) containers: BTreeMap<String, String>,
    /// Service -> why it did not become ready.
    pub(crate) startup_errors: BTreeMap<String, String>,
    pub(crate) startup_ms: Option<u64>,
    /// For the database being upgraded: how long the restore took, and what
    /// the server held afterwards.
    pub(crate) restore_ms: Option<u64>,
    pub(crate) inventory: Vec<String>,
}

/// Inputs shared by both environments.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Context<'a> {
    pub(crate) provisioner: Provisioner<'a>,
    pub(crate) plan: &'a Plan,
    pub(crate) snapshot: &'a Snapshot,
    pub(crate) manifests: &'a BTreeMap<String, FileManifest>,
    pub(crate) run_dir: &'a Path,
    pub(crate) tools: &'a ToolImages,
}

fn image_id(planned: &PlannedService, side: Side) -> EngineResult<String> {
    let image = match side {
        // A rollback runs the versions that are in production now.
        Side::Baseline | Side::Rollback => &planned.baseline,
        Side::Candidate => &planned.candidate,
    };
    image
        .id
        .clone()
        .ok_or_else(|| EngineError::Blocked(format!("image {} was not resolved", image.reference)))
}

/// Creates the network and clones the captured data. Nothing of the application
/// runs yet.
pub(crate) async fn prepare(context: Context<'_>, side: Side) -> EngineResult<Environment> {
    let Context {
        provisioner,
        snapshot,
        manifests,
        tools,
        ..
    } = context;
    let prefix = side.as_str();
    let network = isolation::create_verified(provisioner, prefix, &tools.probe).await?;

    let mut clones = BTreeMap::new();
    for (index, source) in snapshot.sources.iter().enumerate() {
        let clone = provisioner
            .volume(&format!("{prefix}-data-{index}"))
            .await?;
        snapshot::clone_volume(
            provisioner,
            &format!("{prefix}-clone-{index}"),
            &tools.helper,
            &source.volume,
            &clone,
        )
        .await?;
        let actual = snapshot::volume_manifest(
            provisioner,
            &format!("{prefix}-verify-{index}"),
            &tools.helper,
            &clone,
        )
        .await?;
        if manifests.get(&source.volume) != Some(&actual) {
            return Err(EngineError::Blocked(format!(
                "the {prefix} copy of {} differs from the snapshot",
                source.origin
            )));
        }
        clones.insert(source.volume.clone(), clone);
    }

    Ok(Environment {
        side,
        network,
        clones,
        containers: BTreeMap::new(),
        startup_errors: BTreeMap::new(),
        startup_ms: None,
        restore_ms: None,
        inventory: Vec::new(),
    })
}

fn is_upgraded(plan: &Plan, service: &str) -> bool {
    plan.upgrade.as_ref().is_some_and(|u| u.service == service)
}

/// Where a mount goes in this environment. Only the new version of an upgraded
/// database may need its data somewhere else.
fn data_target(context: Context<'_>, side: Side, planned: &PlannedService, target: &str) -> String {
    match &context.plan.upgrade {
        Some(upgrade)
            if side == Side::Candidate
                && upgrade.service == planned.service.name
                && upgrade.data_target == target =>
        {
            procedure::new_data_target(
                target,
                planned.candidate.postgres_major,
                planned.service.env("PGDATA"),
            )
        }
        _ => target.to_owned(),
    }
}

/// The upgraded database starts before anything it does not depend on, so that
/// nothing is connected to it while its databases are replaced. The script
/// does the same.
fn database_first(plan: &Plan, database: &str) -> Vec<String> {
    let mut needed = vec![database.to_owned()];
    let mut next = 0;
    while let Some(name) = needed.get(next).cloned() {
        next += 1;
        if let Some(planned) = plan.services.get(&name) {
            for dependency in &planned.service.depends_on {
                if !needed.contains(&dependency.service) {
                    needed.push(dependency.service.clone());
                }
            }
        }
    }
    let (first, rest): (Vec<String>, Vec<String>) = plan
        .order
        .iter()
        .cloned()
        .partition(|name| needed.contains(name));
    first.into_iter().chain(rest).collect()
}

/// Restores the exports with the commands the upgrade script will run.
async fn move_database(
    context: Context<'_>,
    container: &str,
    service: &str,
    target: &PostgresTarget,
) -> EngineResult<Result<(), String>> {
    let runtime = context.provisioner.runtime;
    let failed = |what: &str, stderr: String| Ok(Err(format!("{what} failed: {}", stderr.trim())));
    for roles in context
        .snapshot
        .roles
        .iter()
        .filter(|r| r.service == service)
    {
        let mut apply = ExecRequest::new(procedure::apply_roles(&target.user));
        apply.stdin = ExecInput::File(snapshot::directory(context.run_dir).join(&roles.file));
        apply.timeout = Duration::from_secs(300);
        let output = runtime.exec(container, apply).await?;
        if output.exit_code != 0 {
            return failed("restoring roles", output.stderr_text());
        }
    }
    for dump in context
        .snapshot
        .databases
        .iter()
        .filter(|d| d.service == service)
    {
        let mut load = ExecRequest::new(procedure::restore(
            &target.user,
            &dump.database,
            &target.database,
        ));
        load.stdin = ExecInput::File(snapshot::verify_dump(context.run_dir, dump).await?);
        load.timeout = RESTORE_TIMEOUT;
        let output = runtime.exec(container, load).await?;
        if output.exit_code != 0 {
            let what = format!("restoring database {}", dump.database);
            return failed(&what, output.stderr_text());
        }
    }
    let mut analyze = ExecRequest::new(procedure::analyze(&target.user));
    analyze.timeout = RESTORE_TIMEOUT;
    let output = runtime.exec(container, analyze).await?;
    if output.exit_code != 0 {
        return failed("rebuilding statistics", output.stderr_text());
    }
    Ok(Ok(()))
}

/// What every database of the server holds. Empty when any of it cannot be
/// read, so that a partial inventory is never compared.
async fn inventory(
    context: Context<'_>,
    container: &str,
    service: &str,
    target: &PostgresTarget,
) -> EngineResult<Vec<String>> {
    let mut lines = Vec::new();
    for dump in context
        .snapshot
        .databases
        .iter()
        .filter(|d| d.service == service)
    {
        let database = PostgresTarget {
            user: target.user.clone(),
            database: dump.database.clone(),
        };
        let query = database.psql(format!("{};\n", procedure::INVENTORY_SQL));
        let output = context.provisioner.runtime.exec(container, query).await?;
        if output.exit_code != 0 || output.truncated {
            tracing::warn!(
                database = %dump.database,
                error = %context.plan.redactor.redact(output.stderr_text().trim()),
                "could not take an inventory"
            );
            return Ok(Vec::new());
        }
        lines.extend(
            output
                .stdout_text()
                .lines()
                .map(|line| format!("{}: {line}", dump.database)),
        );
    }
    Ok(lines)
}

/// Builds the spec of a workload container. There is no way to give it a port,
/// a host mount, a device or a production network.
async fn workload_spec(
    context: Context<'_>,
    environment: &Environment,
    name: &str,
    planned: &PlannedService,
) -> EngineResult<ContainerSpec> {
    let service = &planned.service;
    let mut volumes = Vec::new();
    let mut tmpfs = service.tmpfs.clone();

    for (mount_index, mount) in service.mounts.iter().enumerate() {
        let captured = context.snapshot.sources.iter().find(|source| {
            source
                .consumers
                .iter()
                .any(|(s, target, _)| s == name && target == &mount.target)
        });
        if let Some(source) = captured {
            let clone = environment.clones.get(&source.volume).ok_or_else(|| {
                EngineError::Blocked(format!("no copy exists for {}", source.origin))
            })?;
            volumes.push(VolumeMount {
                volume: clone.clone(),
                target: mount.target.clone(),
                read_only: mount.read_only,
                subpath: snapshot::subpath_for(source),
                seed_from_image: false,
            });
            continue;
        }
        match &mount.kind {
            MountKind::Tmpfs => tmpfs.push(mount.target.clone()),
            // First-boot scripts would create objects that collide with the
            // restore. Mounting anything at their path is also wrong.
            _ if is_first_boot_mount(service, &mount.target) => {}
            // An uncaptured bind mount (host clock files, skipped mounts) may be
            // a single file. A volume there would put a directory in its place,
            // so nothing is mounted. A database data directory is the exception.
            MountKind::Bind(_) if !is_database_managed_mount(service, &mount.target) => {}
            // Database data, anonymous volumes and skipped volumes start empty,
            // exactly as on a first start.
            _ => {
                let volume = context
                    .provisioner
                    .volume(&format!(
                        "{}-fresh-{}-{mount_index}",
                        environment.side.as_str(),
                        slug(name)
                    ))
                    .await?;
                volumes.push(VolumeMount {
                    volume,
                    target: data_target(context, environment.side, planned, &mount.target),
                    read_only: false,
                    subpath: None,
                    seed_from_image: true,
                });
            }
        }
    }

    let mut env: BTreeMap<String, lifeboat_core::secret::Secret> = service
        .environment
        .iter()
        .map(|e| (e.name.clone(), e.value.clone()))
        .collect();
    if environment.side == Side::Candidate {
        env.extend(
            planned
                .candidate_env
                .iter()
                .map(|e| (e.name.clone(), e.value.clone())),
        );
    }

    let mut aliases = vec![name.to_owned()];
    aliases.extend(service.aliases.iter().cloned());
    let resources = &context.plan.config.resources;

    Ok(ContainerSpec {
        image: image_id(planned, environment.side)?,
        env: env.into_iter().collect(),
        command: service.command.clone(),
        entrypoint: service.entrypoint.clone(),
        user: service.user.clone(),
        working_dir: service.working_dir.clone(),
        healthcheck: service.healthcheck.clone(),
        volumes,
        tmpfs,
        network: Some(environment.network.network.clone()),
        aliases,
        memory_bytes: resources.memory_mb_per_service * 1024 * 1024,
        // Validated to be positive and at most 256.
        nano_cpus: (resources.cpus_per_service * 1e9) as u64,
        pids_limit: resources.pids_per_service,
        cap_add: service.cap_add.clone(),
        cap_drop: DROPPED_CAPABILITIES
            .iter()
            .map(|c| (*c).to_owned())
            .collect(),
        restart_max_retries: MAX_RESTARTS,
        shm_size: service.shm_size,
        ..ContainerSpec::default()
    })
}

/// Service names may contain characters that are legal in Compose but awkward in
/// resource names.
pub(crate) fn slug(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn one_shot(plan: &Plan, name: &str) -> bool {
    is_one_shot(
        plan.services
            .values()
            .flat_map(|s| &s.service.depends_on)
            .filter(|d| d.service == name)
            .map(|d| d.condition),
    )
}

async fn state_of(context: Context<'_>, container: &str) -> EngineResult<ContainerState> {
    context
        .provisioner
        .runtime
        .inspect_container(container)
        .await?
        .ok_or_else(|| EngineError::Blocked(format!("rehearsal container {container} disappeared")))
}

/// Waits until a service is ready. `Err(reason)` is evidence about the
/// application, not an engine failure.
async fn wait_ready(
    context: Context<'_>,
    container: &str,
    one_shot: bool,
    deadline: Instant,
) -> EngineResult<Result<(), String>> {
    let mut unhealthy_since: Option<Instant> = None;
    loop {
        let state = state_of(context, container).await?;
        let unhealthy = state.status == ContainerStatus::Running
            && state.health == Some(HealthState::Unhealthy);
        match readiness(&state, one_shot) {
            Readiness::Ready => return Ok(Ok(())),
            Readiness::Failed if unhealthy => {
                let since = *unhealthy_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= UNHEALTHY_GRACE {
                    return Ok(Err("health check stayed unhealthy".into()));
                }
            }
            Readiness::Failed => {
                return Ok(Err(format!(
                    "stopped with exit code {} after {} restarts{}",
                    state.exit_code,
                    state.restart_count,
                    if state.oom_killed {
                        " (killed for memory)"
                    } else {
                        ""
                    }
                )));
            }
            Readiness::Pending => unhealthy_since = None,
        }
        if Instant::now() >= deadline {
            return Ok(Err(if unhealthy {
                "health check was still unhealthy at the startup timeout".into()
            } else {
                "did not become ready before the startup timeout".into()
            }));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Waits for the *final* PostgreSQL server. During initialization the official
/// image runs a temporary server that listens only on the Unix socket, so a TCP
/// check cannot be fooled by it.
async fn wait_postgres(
    context: Context<'_>,
    container: &str,
    target: &PostgresTarget,
    deadline: Instant,
) -> EngineResult<Result<(), String>> {
    loop {
        let state = state_of(context, container).await?;
        match state.status {
            ContainerStatus::Running => {
                let mut ready = ExecRequest::new([
                    "pg_isready",
                    "--host",
                    "127.0.0.1",
                    "--username",
                    &target.user,
                ]);
                ready.timeout = Duration::from_secs(20);
                // The exec can race with a container that is just exiting.
                if let Ok(output) = context.provisioner.runtime.exec(container, ready).await
                    && output.exit_code == 0
                {
                    return Ok(Ok(()));
                }
            }
            ContainerStatus::Exited | ContainerStatus::Other => {
                return Ok(Err(format!(
                    "the database server exited with code {}",
                    state.exit_code
                )));
            }
            ContainerStatus::Created | ContainerStatus::Restarting => {}
        }
        if Instant::now() >= deadline {
            return Ok(Err("the database did not accept connections in time".into()));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Restores roles and databases into a fresh server. `Err(reason)` means the
/// server rejected the data.
async fn restore(
    context: Context<'_>,
    container: &str,
    service: &str,
    target: &PostgresTarget,
) -> EngineResult<Result<(), String>> {
    let runtime = context.provisioner.runtime;
    for roles in context
        .snapshot
        .roles
        .iter()
        .filter(|r| r.service == service)
    {
        // Errors are expected for roles the image already created.
        let mut apply = ExecRequest::new([
            "psql",
            "--no-psqlrc",
            "--quiet",
            "--username",
            &target.user,
            "--dbname",
            &target.database,
        ]);
        apply.stdin = ExecInput::File(snapshot::directory(context.run_dir).join(&roles.file));
        apply.timeout = Duration::from_secs(300);
        let output = runtime.exec(container, apply).await?;
        if output.exit_code != 0 {
            return Ok(Err(format!(
                "restoring roles failed: {}",
                output.stderr_text().trim()
            )));
        }
    }
    for dump in context
        .snapshot
        .databases
        .iter()
        .filter(|d| d.service == service)
    {
        let path = snapshot::verify_dump(context.run_dir, dump).await?;
        // `postgres` and POSTGRES_DB already exist; others are created here.
        if dump.database != target.database && dump.database != "postgres" {
            let mut create = ExecRequest::new([
                "createdb",
                "--username",
                &target.user,
                "--maintenance-db",
                &target.database,
                "--template",
                "template0",
                "--",
                &dump.database,
            ]);
            create.timeout = Duration::from_secs(300);
            let output = runtime.exec(container, create).await?;
            if output.exit_code != 0 {
                return Ok(Err(format!(
                    "creating database {} failed: {}",
                    dump.database,
                    output.stderr_text().trim()
                )));
            }
        }
        let mut load = ExecRequest::new([
            "pg_restore",
            "--exit-on-error",
            "--username",
            &target.user,
            "--dbname",
            &dump.database,
        ]);
        load.stdin = ExecInput::File(path);
        load.timeout = RESTORE_TIMEOUT;
        let output = runtime.exec(container, load).await?;
        if output.exit_code != 0 {
            return Ok(Err(format!(
                "restoring database {} failed: {}",
                dump.database,
                output.stderr_text().trim()
            )));
        }
    }
    Ok(Ok(()))
}

/// Waits until a TCP port answers HTTP, whatever the status. Containers without
/// a health check are "running" long before they serve requests.
async fn wait_http(
    context: Context<'_>,
    environment: &Environment,
    service: &str,
    port: u16,
    deadline: Instant,
) -> EngineResult<Result<(), String>> {
    let url = format!("http://{service}:{port}/");
    let Some(container) = environment.containers.get(service) else {
        return Ok(Ok(()));
    };
    loop {
        let mut request = ExecRequest::new([
            "curl",
            "--silent",
            "--output",
            "/dev/null",
            "--noproxy",
            "*",
            "--max-time",
            "5",
            &url,
        ]);
        request.timeout = Duration::from_secs(20);
        let output = context
            .provisioner
            .runtime
            .exec(&environment.network.probe, request)
            .await?;
        if output.exit_code == 0 {
            return Ok(Ok(()));
        }
        let state = state_of(context, container).await?;
        if state.status == ContainerStatus::Exited {
            return Ok(Err(format!("exited with code {}", state.exit_code)));
        }
        if Instant::now() >= deadline {
            return Ok(Err(format!("port {port} never answered HTTP")));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Starts the services in dependency order, then holds them for the stability
/// window.
pub(crate) async fn start(
    context: Context<'_>,
    environment: &mut Environment,
    progress: &(dyn Fn(&str) + Sync),
) -> EngineResult<()> {
    let plan = context.plan;
    let side = environment.side;
    let timeout = Duration::from_secs(plan.config.rehearsal.startup_timeout_secs);
    let mut ready: BTreeMap<String, bool> = BTreeMap::new();
    let mut application_started: Option<Instant> = None;
    let mut deadline = Instant::now() + timeout;

    let order = plan
        .upgrade
        .as_ref()
        .map_or_else(|| plan.order.clone(), |u| database_first(plan, &u.service));
    for name in &order {
        let Some(planned) = plan.services.get(name) else {
            continue;
        };
        // Satisfy `service_healthy` and `service_completed_successfully`.
        let mut unmet = None;
        for dependency in &planned.service.depends_on {
            let waits = dependency.condition != DependencyCondition::Started;
            if environment.startup_errors.contains_key(&dependency.service) {
                unmet = Some(dependency.service.clone());
            } else if waits
                && !ready.contains_key(&dependency.service)
                && let Some(container) = environment.containers.get(&dependency.service)
            {
                match wait_ready(
                    context,
                    container,
                    one_shot(plan, &dependency.service),
                    deadline,
                )
                .await?
                {
                    Ok(()) => {
                        ready.insert(dependency.service.clone(), true);
                    }
                    Err(reason) => {
                        environment
                            .startup_errors
                            .insert(dependency.service.clone(), reason);
                        unmet = Some(dependency.service.clone());
                    }
                }
            }
        }
        if let Some(dependency) = unmet {
            environment.startup_errors.insert(
                name.clone(),
                format!("not started: dependency {dependency} did not become ready"),
            );
            continue;
        }

        progress(&format!("{}: starting {name}", side.as_str()));
        let spec = workload_spec(context, environment, name, planned).await?;
        let container = context
            .provisioner
            .container(&format!("{}-svc-{}", side.as_str(), slug(name)), spec)
            .await?;
        environment
            .containers
            .insert(name.clone(), container.clone());
        let is_database = planned.service.role == ServiceRole::Postgres;
        if !is_database {
            application_started.get_or_insert_with(Instant::now);
        }
        if let Err(error) = context
            .provisioner
            .runtime
            .start_container(&container)
            .await
        {
            // An image whose entrypoint cannot execute is evidence about the
            // candidate.
            environment
                .startup_errors
                .insert(name.clone(), format!("could not be started: {error}"));
            continue;
        }

        if is_database {
            let target = PostgresTarget::from_service(&planned.service);
            if let Err(reason) = wait_postgres(context, &container, &target, deadline).await? {
                environment.startup_errors.insert(name.clone(), reason);
                continue;
            }
            progress(&format!("{}: restoring {name}", side.as_str()));
            let began = Instant::now();
            let upgraded = is_upgraded(plan, name);
            let restored = if upgraded {
                move_database(context, &container, name, &target).await?
            } else {
                restore(context, &container, name, &target).await?
            };
            if let Err(reason) = restored {
                let changed = planned.baseline.id != planned.candidate.id;
                // Rejection by a *different* candidate server is evidence, and so
                // is an older server refusing the data a newer one produced: that
                // is exactly what a rollback would meet. Any other restore failure
                // means the rehearsal itself is broken.
                if (side == Side::Candidate && changed) || side == Side::Rollback {
                    environment.startup_errors.insert(name.clone(), reason);
                    continue;
                }
                return Err(EngineError::Blocked(format!(
                    "could not restore the snapshot into {name}: {reason}"
                )));
            }
            if upgraded {
                environment.restore_ms =
                    Some(u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX));
                environment.inventory = inventory(context, &container, name, &target).await?;
            }
            // Restore time depends on data size, not on the application.
            deadline += began.elapsed();
        }
    }

    for (name, container) in &environment.containers {
        if environment.startup_errors.contains_key(name) {
            continue;
        }
        progress(&format!("{}: waiting for {name}", side.as_str()));
        if let Err(reason) = wait_ready(context, container, one_shot(plan, name), deadline).await? {
            environment.startup_errors.insert(name.clone(), reason);
        }
    }

    let mut targets: Vec<(String, u16)> = plan
        .verification
        .http
        .iter()
        .map(|c| (c.service.clone(), c.port))
        .collect();
    targets.sort();
    targets.dedup();
    for (service, port) in targets {
        if environment.startup_errors.contains_key(&service) {
            continue;
        }
        progress(&format!("{}: waiting for {service}:{port}", side.as_str()));
        if let Err(reason) = wait_http(context, environment, &service, port, deadline).await? {
            environment.startup_errors.insert(service, reason);
        }
    }

    environment.startup_ms = (environment.startup_errors.is_empty())
        .then_some(application_started)
        .flatten()
        .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX));

    let window = plan.config.rehearsal.stability_window_secs;
    progress(&format!("{}: observing for {window}s", side.as_str()));
    tokio::time::sleep(Duration::from_secs(window)).await;
    Ok(())
}

/// Removes one environment, leaving the snapshot for the other side.
pub(crate) async fn teardown(
    provisioner: Provisioner<'_>,
    side: Side,
) -> EngineResult<crate::provision::CleanupReport> {
    let prefix = format!("{}-", side.as_str());
    let report =
        crate::provision::cleanup_run(provisioner, &|purpose| !purpose.starts_with(&prefix))
            .await?;
    if let Some(failure) = report.failed.first() {
        // The final cleanup retries and reports anything still present.
        tracing::warn!(%failure, "could not remove part of an environment");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_resource_name_safe() {
        assert_eq!(slug("Web.App/1"), "web-app-1");
    }
}
