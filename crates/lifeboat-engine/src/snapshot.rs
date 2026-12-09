//! Capturing the production baseline.
//!
//! Production is only read: `pg_dump` runs inside the database container, and
//! volumes and bind paths are mounted read-only into a helper with no network.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use lifeboat_core::evidence::FileManifest;
use lifeboat_core::runtime::{
    CaptureSource, ContainerSpec, ExecRequest, ResourceKind, VolumeMount,
};
use lifeboat_verify::database::PostgresTarget;
use lifeboat_verify::files::manifest_from_stream;
use serde::{Deserialize, Serialize};

use crate::consistency::{CaptureFacts, classify};
use crate::plan::{Consumer, Plan, SourceOrigin};
use crate::production::{self, Session};
use crate::provision::Provisioner;
use crate::{EngineError, EngineResult};

/// Entry name used when a captured source is a single file.
const SINGLE_FILE: &str = "file";
const SOURCE_DIR: &str = "/lifeboat-src";
const DEST_DIR: &str = "/lifeboat-dst";
const VIEW_DIR: &str = "/lifeboat-data";
const DUMP_TIMEOUT: Duration = Duration::from_secs(6 * 3600);
const COPY_TIMEOUT: Duration = Duration::from_secs(6 * 3600);

/// Prints `kind bytes` for the source without modifying anything.
const MEASURE_SCRIPT: &str = "if [ -d /lifeboat-src ]; then k=dir; else k=file; fi; \
     echo \"$k $(du -sb /lifeboat-src | cut -f1)\"";
/// Prints the free bytes of the engine's volume storage.
const FREE_SCRIPT: &str = "df -B1 --output=avail /lifeboat-dst | tail -n 1";
/// Copies preserving ownership, modes, links and, where supported, reflinks.
const COPY_SCRIPT: &str = "set -e; if [ -d /lifeboat-src ]; then \
     cp -a --reflink=auto /lifeboat-src/. /lifeboat-dst/; else \
     cp -a --reflink=auto /lifeboat-src /lifeboat-dst/file; fi";

/// One exported database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DatabaseDump {
    pub(crate) service: String,
    pub(crate) database: String,
    pub(crate) file: String,
    pub(crate) bytes: u64,
    pub(crate) blake3: String,
}

/// Cluster-wide roles of one PostgreSQL service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RolesDump {
    pub(crate) service: String,
    pub(crate) file: String,
}

/// One captured volume or bind path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CapturedSource {
    pub(crate) origin: String,
    /// The Lifeboat-owned snapshot volume.
    pub(crate) volume: String,
    pub(crate) single_file: bool,
    pub(crate) bytes: u64,
    /// `(service, target, read_only)`.
    pub(crate) consumers: Vec<(String, String, bool)>,
    /// File holding the manifest of the snapshot volume.
    pub(crate) manifest_file: String,
}

/// The immutable description of a capture. Its presence on disk means the
/// capture completed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub(crate) fingerprint: String,
    pub(crate) taken_at: String,
    pub(crate) databases: Vec<DatabaseDump>,
    pub(crate) roles: Vec<RolesDump>,
    pub(crate) sources: Vec<CapturedSource>,
    pub(crate) consistency: String,
    pub(crate) consistency_reasons: Vec<String>,
    pub(crate) production_access: Vec<String>,
}

/// The directory holding copies of production data for a run.
pub(crate) fn directory(run_dir: &Path) -> PathBuf {
    run_dir.join("snapshot")
}

fn manifest_path(run_dir: &Path) -> PathBuf {
    directory(run_dir).join("snapshot.json")
}

/// Writes an owner-only file through a temporary name, so that a reader sees
/// either nothing or the whole content.
pub(crate) fn write_private(path: &Path, content: &[u8]) -> EngineResult<()> {
    use std::io::Write;
    let temporary = path.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|e| EngineError::io(&temporary, e))?;
    file.write_all(content)
        .and_then(|()| file.sync_all())
        .map_err(|e| EngineError::io(&temporary, e))?;
    std::fs::rename(&temporary, path).map_err(|e| EngineError::io(path, e))
}

pub(crate) fn load(run_dir: &Path) -> EngineResult<Option<Snapshot>> {
    let path = manifest_path(run_dir);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| EngineError::io(&path, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(EngineError::io(&path, e)),
    }
}

pub(crate) async fn hash_file(path: PathBuf) -> EngineResult<(u64, String)> {
    let shown = path.clone();
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            total += n as u64;
        }
        Ok::<_, std::io::Error>((total, hasher.finalize().to_hex().to_string()))
    })
    .await
    .map_err(|e| EngineError::io(&shown, e))?
    .map_err(|e| EngineError::io(&shown, e))
}

/// Verifies a dump has not changed since capture.
pub(crate) async fn verify_dump(run_dir: &Path, dump: &DatabaseDump) -> EngineResult<PathBuf> {
    let path = directory(run_dir).join(&dump.file);
    let (bytes, digest) = hash_file(path.clone()).await?;
    if bytes != dump.bytes || digest != dump.blake3 {
        return Err(EngineError::Blocked(format!(
            "snapshot file {} no longer matches its recorded hash",
            dump.file
        )));
    }
    Ok(path)
}

/// A short-lived helper: no network, no capabilities beyond file access.
fn helper_spec(image: &str, script: &str) -> ContainerSpec {
    ContainerSpec {
        image: image.to_owned(),
        entrypoint: Some(vec!["sh".into()]),
        command: Some(vec!["-c".into(), script.to_owned()]),
        user: Some("0:0".into()),
        network: None,
        memory_bytes: 512 * 1024 * 1024,
        nano_cpus: 2_000_000_000,
        pids_limit: 128,
        cap_drop: vec!["ALL".into()],
        cap_add: ["CHOWN", "DAC_OVERRIDE", "FOWNER", "FSETID", "MKNOD"]
            .map(str::to_owned)
            .to_vec(),
        read_only_rootfs: true,
        ..ContainerSpec::default()
    }
}

/// Runs a helper to completion, removes it and returns its output.
pub(crate) async fn run_helper(
    provisioner: Provisioner<'_>,
    purpose: &str,
    spec: ContainerSpec,
) -> EngineResult<String> {
    let name = provisioner.container(purpose, spec).await?;
    provisioner.runtime.start_container(&name).await?;
    let code = tokio::time::timeout(COPY_TIMEOUT, provisioner.runtime.wait_container(&name))
        .await
        .map_err(|_| EngineError::Blocked(format!("helper {purpose} timed out")))??;
    let output = provisioner.runtime.logs(&name, 200, 64 * 1024).await?;
    provisioner.destroy(ResourceKind::Container, &name).await?;
    if code != 0 {
        return Err(EngineError::Blocked(format!(
            "helper {purpose} exited with {code}: {}",
            output.trim()
        )));
    }
    Ok(output)
}

fn mount_of(volume: &str, target: &str, read_only: bool) -> VolumeMount {
    VolumeMount {
        volume: volume.to_owned(),
        target: target.to_owned(),
        read_only,
        ..VolumeMount::default()
    }
}

/// A helper spec with a production source mounted read-only.
fn source_spec(image: &str, script: &str, origin: &SourceOrigin) -> ContainerSpec {
    let mut spec = helper_spec(image, script);
    match origin {
        SourceOrigin::Volume(name) => spec.volumes.push(mount_of(name, SOURCE_DIR, true)),
        SourceOrigin::Bind(path) => spec.capture_sources.push(CaptureSource {
            host_path: path.clone(),
            target: SOURCE_DIR.into(),
        }),
    }
    spec
}

/// Copies one Lifeboat volume into another.
pub(crate) async fn clone_volume(
    provisioner: Provisioner<'_>,
    purpose: &str,
    helper_image: &str,
    from: &str,
    to: &str,
) -> EngineResult<()> {
    let mut spec = helper_spec(helper_image, COPY_SCRIPT);
    spec.volumes = vec![
        mount_of(from, SOURCE_DIR, true),
        mount_of(to, DEST_DIR, false),
    ];
    run_helper(provisioner, purpose, spec).await.map(drop)
}

/// The file manifest of a Lifeboat volume, read through a container that is
/// created but never started.
pub(crate) async fn volume_manifest(
    provisioner: Provisioner<'_>,
    purpose: &str,
    helper_image: &str,
    volume: &str,
) -> EngineResult<FileManifest> {
    let mut spec = helper_spec(helper_image, "true");
    spec.volumes = vec![mount_of(volume, VIEW_DIR, true)];
    let name = provisioner.container(purpose, spec).await?;
    let stream = provisioner.runtime.export_path(&name, VIEW_DIR).await?;
    let manifest = manifest_from_stream(stream)
        .await
        .map_err(|e| EngineError::Blocked(format!("cannot verify volume {volume}: {e}")))?;
    provisioner.destroy(ResourceKind::Container, &name).await?;
    Ok(manifest)
}

/// Captures everything the plan lists.
pub(crate) async fn capture(
    provisioner: Provisioner<'_>,
    plan: &Plan,
    run_dir: &Path,
    helper_image: &str,
    progress: &(dyn Fn(&str) + Sync),
) -> EngineResult<Snapshot> {
    let dir = directory(run_dir);
    std::fs::create_dir_all(&dir).map_err(|e| EngineError::io(&dir, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| EngineError::io(&dir, e))?;
    }

    let mut access = Vec::new();

    // Size every source before copying anything.
    let mut measured = Vec::new();
    for (index, source) in plan.sources.iter().enumerate() {
        // Checked again here: the plan may be minutes old, and mounting a volume
        // that has since been removed would create it.
        if let SourceOrigin::Volume(name) = &source.origin
            && provisioner.runtime.inspect_volume(name).await?.is_none()
        {
            return Err(EngineError::Blocked(format!(
                "production volume {name:?} no longer exists"
            )));
        }
        progress(&format!("measuring {}", source.origin.describe()));
        let output = run_helper(
            provisioner,
            &format!("capture-measure-{index}"),
            source_spec(helper_image, MEASURE_SCRIPT, &source.origin),
        )
        .await?;
        let (kind, bytes) = parse_measure(&output).ok_or_else(|| {
            EngineError::Blocked(format!("cannot size {}", source.origin.describe()))
        })?;
        access.push(format!(
            "read {} (read-only mount)",
            source.origin.describe()
        ));
        measured.push((kind, bytes));
    }
    check_disk(provisioner, plan, helper_image, &measured).await?;

    let writers_before = plan.running_writers();
    let (databases, roles) =
        dump_databases(provisioner, plan, run_dir, progress, &mut access).await?;

    let mut sources = Vec::new();
    for (index, (source, (single_file, bytes))) in plan.sources.iter().zip(measured).enumerate() {
        progress(&format!("copying {}", source.origin.describe()));
        let volume = provisioner.volume(&format!("snap-{index}")).await?;
        let mut spec = source_spec(helper_image, COPY_SCRIPT, &source.origin);
        spec.volumes.push(mount_of(&volume, DEST_DIR, false));
        run_helper(provisioner, &format!("capture-copy-{index}"), spec).await?;
        let manifest = volume_manifest(
            provisioner,
            &format!("capture-hash-{index}"),
            helper_image,
            &volume,
        )
        .await?;
        let manifest_file = format!("files-{index}.json");
        let encoded = serde_json::to_vec(&manifest).map_err(|e| EngineError::io(&dir, e))?;
        write_private(&dir.join(&manifest_file), &encoded)?;
        sources.push(CapturedSource {
            origin: source.origin.describe(),
            volume,
            single_file,
            bytes,
            consumers: source
                .consumers
                .iter()
                .map(
                    |Consumer {
                         service,
                         target,
                         read_only,
                     }| (service.clone(), target.clone(), *read_only),
                )
                .collect(),
            manifest_file,
        });
    }

    // A writer that started or stopped during the capture counts as active.
    let mut writers = writers_before;
    writers.extend(currently_running_writers(provisioner, plan).await?);
    writers.sort();
    writers.dedup();
    let (class, reasons) = classify(&CaptureFacts {
        databases: roles.len(),
        file_sources: sources.len(),
        active_writers: writers,
    });
    if class < plan.config.snapshot.require {
        return Err(EngineError::Blocked(format!(
            "capture is only {}, but {} is required",
            class.as_str(),
            plan.config.snapshot.require.as_str()
        )));
    }

    let snapshot = Snapshot {
        fingerprint: plan.fingerprint(),
        taken_at: jiff::Timestamp::now().to_string(),
        databases,
        roles,
        sources,
        consistency: class.as_str().to_owned(),
        consistency_reasons: reasons,
        production_access: access,
    };
    let encoded = serde_json::to_vec_pretty(&snapshot).map_err(|e| EngineError::io(&dir, e))?;
    write_private(&manifest_path(run_dir), &encoded)?;
    Ok(snapshot)
}

fn parse_measure(output: &str) -> Option<(bool, u64)> {
    let (kind, bytes) = output.trim().split_once(' ')?;
    let single_file = match kind {
        "file" => true,
        "dir" => false,
        _ => return None,
    };
    Some((single_file, bytes.parse().ok()?))
}

/// The snapshot and each environment hold a full copy (reflinks may need less,
/// but cannot be assumed).
fn required_bytes(source_bytes: u64, parallel: bool, reserve: u64) -> u64 {
    let copies = if parallel { 3 } else { 2 };
    source_bytes.saturating_mul(copies).saturating_add(reserve)
}

async fn check_disk(
    provisioner: Provisioner<'_>,
    plan: &Plan,
    helper_image: &str,
    measured: &[(bool, u64)],
) -> EngineResult<()> {
    let volume = provisioner.volume("capture-df").await?;
    let mut spec = helper_spec(helper_image, FREE_SCRIPT);
    spec.volumes.push(mount_of(&volume, DEST_DIR, false));
    let output = run_helper(provisioner, "capture-df-run", spec).await?;
    provisioner.destroy(ResourceKind::Volume, &volume).await?;
    let free: u64 = output
        .trim()
        .parse()
        .map_err(|_| EngineError::Blocked("cannot determine free disk space".into()))?;
    let total: u64 = measured.iter().map(|m| m.1).sum();
    let needed = required_bytes(
        total,
        plan.config.rehearsal.strategy == lifeboat_config::Strategy::Parallel,
        plan.config.resources.min_free_disk_mb * 1024 * 1024,
    );
    if free < needed {
        return Err(EngineError::Blocked(format!(
            "not enough disk space: {} MiB free, {} MiB needed ({} MiB of data plus reserve)",
            free >> 20,
            needed >> 20,
            total >> 20
        )));
    }
    Ok(())
}

async fn currently_running_writers(
    provisioner: Provisioner<'_>,
    plan: &Plan,
) -> EngineResult<Vec<String>> {
    let containers = provisioner
        .runtime
        .project_containers(&plan.project)
        .await?;
    Ok(containers
        .into_iter()
        .filter(|c| c.running)
        .filter(|c| {
            plan.services
                .get(&c.service)
                .is_some_and(|s| s.service.role != lifeboat_core::deployment::ServiceRole::Postgres)
        })
        .map(|c| c.service)
        .collect())
}

/// Says in plain words why an export failed, where PostgreSQL's wording would
/// not.
fn explain(stderr: &str) -> Option<&'static str> {
    let gave_up = stderr.contains("LOCK TABLE")
        && (stderr.contains("statement timeout") || stderr.contains("lock timeout"));
    gave_up.then_some(
        "gave up waiting for a table lock, probably held by a schema migration or a \
         long transaction. Run again when it has finished, or raise \
         snapshot.lock_wait_timeout_secs.",
    )
}

async fn production_exec(
    provisioner: Provisioner<'_>,
    container: &str,
    request: ExecRequest,
) -> EngineResult<String> {
    let program = request.command.first().cloned().unwrap_or_default();
    let output = provisioner.runtime.exec(container, request).await?;
    if output.exit_code != 0 {
        let stderr = output.stderr_text();
        let explanation = explain(&stderr).map_or_else(String::new, |e| format!("{e}\n"));
        return Err(EngineError::Blocked(format!(
            "{program} on the production database failed ({}): {explanation}{}",
            output.exit_code,
            stderr.trim()
        )));
    }
    Ok(output.stdout_text())
}

async fn dump_databases(
    provisioner: Provisioner<'_>,
    plan: &Plan,
    run_dir: &Path,
    progress: &(dyn Fn(&str) + Sync),
    access: &mut Vec<String>,
) -> EngineResult<(Vec<DatabaseDump>, Vec<RolesDump>)> {
    let dir = directory(run_dir);
    let run = provisioner.run;
    // An export waiting for a lock holds the locks it already has, which can
    // stall production behind it. Better to give up.
    let lock_wait = format!(
        "--lock-wait-timeout={}",
        plan.config.snapshot.lock_wait_timeout_secs * 1000
    );
    let mut sessions = Vec::new();
    let mut dumps = Vec::new();
    let mut roles = Vec::new();
    for (service_index, planned) in plan.databases().enumerate() {
        let service = &planned.service.name;
        let container = planned
            .service
            .running
            .as_ref()
            .filter(|r| r.running)
            .map(|r| r.id.clone())
            .ok_or_else(|| {
                EngineError::Blocked(format!("production database {service} is not running"))
            })?;
        let target = PostgresTarget::from_service(&planned.service);
        sessions.push(Session {
            service: service.clone(),
            container: container.clone(),
            user: target.user.clone(),
            database: target.database.clone(),
        });
        production::record(run_dir, &sessions)?;

        // Every non-template database, so that none is silently left out.
        let mut list = production::request(
            run,
            [
                "psql",
                "--no-psqlrc",
                "--no-password",
                "--tuples-only",
                "--no-align",
                "--username",
                &target.user,
                "--dbname",
                &target.database,
                "--command",
                "SELECT json_agg(datname ORDER BY datname) FROM pg_database \
             WHERE NOT datistemplate AND datallowconn",
            ],
        );
        list.timeout = Duration::from_secs(60);
        let listed = production_exec(provisioner, &container, list).await?;
        let names: Vec<String> = serde_json::from_str(listed.trim())
            .map_err(|_| EngineError::Blocked(format!("cannot list the databases of {service}")))?;
        access.push(format!("exec psql in {service}: list databases"));

        progress(&format!("exporting roles of {service}"));
        let roles_file = format!("roles-{service_index}.sql");
        let _ = std::fs::remove_file(dir.join(&roles_file));
        let mut globals = production::request(
            run,
            [
                "pg_dumpall",
                "--roles-only",
                &lock_wait,
                "--no-password",
                "--username",
                &target.user,
                "--database",
                &target.database,
            ],
        );
        globals.stdout_file = Some(dir.join(&roles_file));
        globals.timeout = Duration::from_secs(300);
        production_exec(provisioner, &container, globals).await?;
        access.push(format!("exec pg_dumpall --roles-only in {service}"));
        roles.push(RolesDump {
            service: service.clone(),
            file: roles_file,
        });

        for (database_index, database) in names.iter().enumerate() {
            progress(&format!("exporting database {database} of {service}"));
            let file = format!("db-{service_index}-{database_index}.dump");
            let path = dir.join(&file);
            let _ = std::fs::remove_file(&path);
            // `--dbname` takes the name as one argument; a name containing `=`
            // would be read as a connection string, so it is refused.
            if database.contains('=') || database.starts_with("postgresql:") {
                return Err(EngineError::Blocked(format!(
                    "database name {database:?} cannot be passed safely"
                )));
            }
            let mut dump = production::request(
                run,
                [
                    "pg_dump",
                    "--format=custom",
                    &lock_wait,
                    "--no-password",
                    "--username",
                    &target.user,
                    "--dbname",
                    database,
                ],
            );
            dump.stdout_file = Some(path.clone());
            dump.timeout = DUMP_TIMEOUT;
            production_exec(provisioner, &container, dump).await?;
            access.push(format!("exec pg_dump of {database} in {service}"));
            let (bytes, blake3) = hash_file(path).await?;
            dumps.push(DatabaseDump {
                service: service.clone(),
                database: database.clone(),
                file,
                bytes,
                blake3,
            });
        }
    }
    // Every export finished, so nothing is left running.
    production::forget(run_dir)?;
    Ok((dumps, roles))
}

/// Loads the snapshot manifest of each captured volume, keyed by volume name.
pub(crate) fn source_manifests(
    run_dir: &Path,
    snapshot: &Snapshot,
) -> EngineResult<BTreeMap<String, FileManifest>> {
    snapshot
        .sources
        .iter()
        .map(|source| {
            let path = directory(run_dir).join(&source.manifest_file);
            let bytes = std::fs::read(&path).map_err(|e| EngineError::io(&path, e))?;
            let manifest = serde_json::from_slice(&bytes).map_err(|e| EngineError::io(&path, e))?;
            Ok((source.volume.clone(), manifest))
        })
        .collect()
}

/// The mount entry used when a captured source is a single file.
pub(crate) fn subpath_for(source: &CapturedSource) -> Option<String> {
    source.single_file.then(|| SINGLE_FILE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_estimate_accounts_for_every_copy_and_cannot_overflow() {
        assert_eq!(required_bytes(100, false, 5), 205);
        assert_eq!(required_bytes(100, true, 5), 305);
        assert_eq!(required_bytes(u64::MAX, true, 5), u64::MAX);
    }

    #[test]
    fn a_lock_wait_that_gave_up_is_explained() {
        // As printed by pg_dump 16, which implements its lock limit with a
        // statement timeout.
        let real = "pg_dump: error: query failed: ERROR:  canceling statement due to \
                    statement timeout\npg_dump: detail: Query was: LOCK TABLE \
                    public.documents IN ACCESS SHARE MODE";
        assert!(explain(real).is_some_and(|m| m.contains("table lock")));
        let other = real.replace("statement timeout", "lock timeout");
        assert!(explain(&other).is_some());
        assert_eq!(explain("pg_dump: error: permission denied"), None);
        // A timeout on anything but taking a lock is not a lock problem.
        assert_eq!(
            explain("ERROR:  canceling statement due to statement timeout"),
            None
        );
    }

    #[test]
    fn measurement_output_is_parsed_strictly() {
        assert_eq!(parse_measure("dir 4096\n"), Some((false, 4096)));
        assert_eq!(parse_measure("file 12"), Some((true, 12)));
        assert_eq!(parse_measure("du: error"), None);
        assert_eq!(parse_measure(""), None);
    }

    #[test]
    fn helpers_never_have_a_network() {
        let spec = source_spec("img", COPY_SCRIPT, &SourceOrigin::Bind("/srv/x".into()));
        assert!(spec.network.is_none());
        assert!(spec.read_only_rootfs);
        assert_eq!(spec.cap_drop, ["ALL"]);
        let volume = source_spec("img", COPY_SCRIPT, &SourceOrigin::Volume("v".into()));
        assert!(
            volume.volumes[0].read_only,
            "production volumes are read-only"
        );
    }

    #[tokio::test]
    async fn a_tampered_dump_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(directory(dir.path())).unwrap();
        let path = directory(dir.path()).join("d.dump");
        std::fs::write(&path, b"original").unwrap();
        let (bytes, blake3) = hash_file(path.clone()).await.unwrap();
        let dump = DatabaseDump {
            service: "db".into(),
            database: "app".into(),
            file: "d.dump".into(),
            bytes,
            blake3,
        };
        verify_dump(dir.path(), &dump).await.unwrap();
        std::fs::write(&path, b"tampered").unwrap();
        assert!(verify_dump(dir.path(), &dump).await.is_err());
    }
}
