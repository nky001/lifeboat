//! The journal store.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use lifeboat_core::ids::{InstallId, RunId};
use lifeboat_core::lifecycle::RunState;
use lifeboat_core::runtime::ResourceKind;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::lock::FileLock;
use crate::{JournalError, JournalResult, schema};

/// A persisted run.
#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    /// Run ID.
    pub run_id: RunId,
    /// Compose project.
    pub project: String,
    /// Current state.
    pub state: RunState,
    /// RFC 3339 creation time.
    pub created_at: String,
    /// RFC 3339 time of the last change.
    pub updated_at: String,
    /// The serialized, secret-free run request, used to resume.
    #[serde(skip)]
    pub request: String,
    /// Verdict, once known.
    pub verdict: Option<String>,
    /// Final or failure message.
    pub message: Option<String>,
    /// A cancellation was requested.
    pub cancel_requested: bool,
}

/// One timeline entry.
#[derive(Debug, Clone, Serialize)]
pub struct EventRecord {
    /// RFC 3339 time.
    pub at: String,
    /// State at the time.
    pub state: String,
    /// What happened.
    pub detail: String,
}

/// Lifecycle of a journaled resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceStatus {
    /// About to be created; it may or may not exist.
    Intended,
    /// Creation succeeded.
    Created,
    /// Removal confirmed.
    Removed,
}

impl ResourceStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Intended => "intended",
            Self::Created => "created",
            Self::Removed => "removed",
        }
    }
}

/// A journaled resource.
#[derive(Debug, Clone)]
pub struct ResourceRecord {
    /// Kind.
    pub kind: ResourceKind,
    /// Engine name.
    pub name: String,
    /// Purpose label.
    pub purpose: String,
    /// Status.
    pub status: ResourceStatus,
}

/// The journal of one state directory.
#[derive(Debug)]
pub struct Journal {
    root: PathBuf,
    connection: Mutex<Connection>,
    install_id: InstallId,
}

fn now() -> String {
    jiff::Timestamp::now().to_string()
}

fn io_error(path: &Path) -> impl Fn(std::io::Error) -> JournalError + '_ {
    move |source| JournalError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Creates a directory tree readable only by the owner. Snapshots contain a copy
/// of production data.
fn create_private_dir(path: &Path) -> JournalResult<()> {
    std::fs::create_dir_all(path).map_err(io_error(path))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(io_error(path))?;
    }
    Ok(())
}

/// SQLite would create the file readable by everyone, relying on the directory.
fn create_private_file(path: &Path) -> JournalResult<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop).map_err(io_error(path))
}

/// Prepares the state directory. Permissions are only ever changed on a
/// directory Lifeboat created, an empty one, or one that already holds its
/// journal, and only when it belongs to `user`. Anything else is refused
/// untouched.
fn claim_state_dir(root: &Path, user: Option<u32>) -> JournalResult<()> {
    ensure_owned(root, user)?;
    match std::fs::read_dir(root) {
        Ok(mut entries) => {
            if entries.next().is_some() && !root.join(DATABASE).is_file() {
                return Err(JournalError::NotAStateDirectory(root.to_owned()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(root)(error)),
    }
    std::fs::create_dir_all(root).map_err(io_error(root))?;
    // Again: someone may have created it since it was found to be missing.
    ensure_owned(root, user)?;
    create_private_dir(root)
}

/// Whoever owns a directory controls what is in it, whatever the modes of the
/// files inside: they can replace them. That includes whoever owns a link
/// pointing at it, since they can point it elsewhere.
fn ensure_owned(path: &Path, user: Option<u32>) -> JournalResult<()> {
    let Some(user) = user else {
        return Ok(());
    };
    #[cfg(unix)]
    for found in [std::fs::symlink_metadata(path), std::fs::metadata(path)] {
        use std::os::unix::fs::MetadataExt;
        match found {
            Ok(metadata) if metadata.uid() != user => {
                return Err(JournalError::ForeignStateDirectory(path.to_owned()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(path)(error)),
        }
    }
    #[cfg(not(unix))]
    let _ = (path, user);
    Ok(())
}

const DATABASE: &str = "journal.db";

/// The user this process acts as, when the platform can say.
fn effective_user() -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").ok().map(|m| m.uid())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

impl Journal {
    /// Opens, creating if necessary, the journal in `root`. `new_install_id` is
    /// used only when the state directory is new.
    pub fn open(root: &Path, new_install_id: &InstallId) -> JournalResult<Self> {
        claim_state_dir(root, effective_user())?;
        // The database comes first: it is what marks the directory as ours.
        let database = root.join(DATABASE);
        create_private_file(&database)?;
        let mut connection = Connection::open(database)?;
        create_private_dir(&root.join("locks"))?;
        create_private_dir(&root.join("runs"))?;
        connection.busy_timeout(Duration::from_secs(10))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        // A record must survive power loss before the resource it describes exists.
        connection.pragma_update(None, "synchronous", "FULL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        schema::migrate(&mut connection)?;
        connection.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('install_id', ?1)",
            params![new_install_id.as_str()],
        )?;
        let stored: String =
            connection.query_row("SELECT value FROM meta WHERE key = 'install_id'", [], |r| {
                r.get(0)
            })?;
        let install_id = stored
            .parse()
            .map_err(|e| JournalError::Corrupt(format!("{e}")))?;
        Ok(Self {
            root: root.to_owned(),
            connection: Mutex::new(connection),
            install_id,
        })
    }

    /// The identity that scopes resource ownership.
    pub fn install_id(&self) -> &InstallId {
        &self.install_id
    }

    /// The private directory for a run's snapshot and reports.
    pub fn run_dir(&self, run: &RunId) -> JournalResult<PathBuf> {
        let path = self.root.join("runs").join(run.as_str());
        create_private_dir(&path)?;
        Ok(path)
    }

    /// Holds the lock that prevents two runs against one deployment.
    pub fn lock_deployment(&self, project: &str) -> JournalResult<FileLock> {
        // The project name is hex-encoded so that no name can escape the
        // directory.
        let encoded: String = project.bytes().map(|b| format!("{b:02x}")).collect();
        let path = self
            .root
            .join("locks")
            .join(format!("project-{encoded}.lock"));
        FileLock::try_acquire(&path, &format!("deployment {project:?}"))
    }

    /// Holds the lock that marks a run as owned by a live process.
    pub fn lock_run(&self, run: &RunId) -> JournalResult<FileLock> {
        let path = self.root.join("locks").join(format!("run-{run}.lock"));
        FileLock::try_acquire(&path, &format!("run {run}"))
    }

    /// True when no process is currently executing the run.
    pub fn is_orphaned(&self, run: &RunId) -> JournalResult<bool> {
        match self.lock_run(run) {
            Ok(_probe) => Ok(true),
            Err(JournalError::Locked { .. }) => Ok(false),
            Err(other) => Err(other),
        }
    }

    fn connection(&self) -> MutexGuard<'_, Connection> {
        // Every mutation is a SQLite transaction, so a panic while holding the
        // guard cannot leave partial state behind.
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a new run in the `CREATED` state.
    pub fn create_run(&self, run: &RunId, project: &str, request: &str) -> JournalResult<()> {
        let at = now();
        self.connection().execute(
            "INSERT INTO runs (run_id, project, state, created_at, updated_at, request)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
            params![
                run.as_str(),
                project,
                RunState::Created.as_str(),
                at,
                request
            ],
        )?;
        Ok(())
    }

    /// Validates and persists a transition together with its timeline entry.
    pub fn transition(&self, run: &RunId, to: RunState, detail: &str) -> JournalResult<()> {
        let mut connection = self.connection();
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: String = transaction
            .query_row(
                "SELECT state FROM runs WHERE run_id = ?1",
                params![run.as_str()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| JournalError::UnknownRun(run.to_string()))?;
        let current: RunState = current
            .parse()
            .map_err(|e| JournalError::Corrupt(format!("{e}")))?;
        current.transition(to)?;
        let at = now();
        transaction.execute(
            "UPDATE runs SET state = ?2, updated_at = ?3 WHERE run_id = ?1",
            params![run.as_str(), to.as_str(), at],
        )?;
        transaction.execute(
            "INSERT INTO events (run_id, at, state, detail) VALUES (?1, ?2, ?3, ?4)",
            params![run.as_str(), at, to.as_str(), detail],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Stores the outcome.
    pub fn set_outcome(
        &self,
        run: &RunId,
        verdict: Option<&str>,
        message: &str,
    ) -> JournalResult<()> {
        self.connection().execute(
            "UPDATE runs SET verdict = COALESCE(?2, verdict), message = ?3, updated_at = ?4
             WHERE run_id = ?1",
            params![run.as_str(), verdict, message, now()],
        )?;
        Ok(())
    }

    /// Asks a live run to stop. Returns false when the run is already over.
    pub fn request_cancel(&self, run: &RunId) -> JournalResult<bool> {
        if self.run(run)?.state.is_terminal() {
            return Ok(false);
        }
        self.connection().execute(
            "UPDATE runs SET cancel_requested = 1 WHERE run_id = ?1",
            params![run.as_str()],
        )?;
        Ok(true)
    }

    /// Clears a cancellation request before a resume.
    pub fn clear_cancel(&self, run: &RunId) -> JournalResult<()> {
        self.connection().execute(
            "UPDATE runs SET cancel_requested = 0 WHERE run_id = ?1",
            params![run.as_str()],
        )?;
        Ok(())
    }

    /// One run.
    pub fn run(&self, run: &RunId) -> JournalResult<RunRecord> {
        self.connection()
            .query_row(
                &format!("SELECT {RUN_COLUMNS} FROM runs WHERE run_id = ?1"),
                params![run.as_str()],
                read_run,
            )
            .optional()?
            .ok_or_else(|| JournalError::UnknownRun(run.to_string()))?
    }

    /// Runs, newest first.
    pub fn runs(&self, limit: u32) -> JournalResult<Vec<RunRecord>> {
        let connection = self.connection();
        let mut statement = connection.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs ORDER BY created_at DESC, run_id DESC LIMIT ?1"
        ))?;
        let rows = statement.query_map(params![limit], read_run)?;
        rows.map(|r| r?).collect()
    }

    /// The timeline of a run.
    pub fn events(&self, run: &RunId) -> JournalResult<Vec<EventRecord>> {
        let connection = self.connection();
        let mut statement = connection
            .prepare("SELECT at, state, detail FROM events WHERE run_id = ?1 ORDER BY id")?;
        let rows = statement.query_map(params![run.as_str()], |r| {
            Ok(EventRecord {
                at: r.get(0)?,
                state: r.get(1)?,
                detail: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Writes or updates a resource record.
    pub fn record_resource(
        &self,
        run: &RunId,
        kind: ResourceKind,
        name: &str,
        purpose: &str,
        status: ResourceStatus,
    ) -> JournalResult<()> {
        self.connection().execute(
            "INSERT INTO resources (run_id, kind, name, purpose, status)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (run_id, kind, name) DO UPDATE SET status = excluded.status",
            params![run.as_str(), kind.as_str(), name, purpose, status.as_str()],
        )?;
        Ok(())
    }

    /// Resources not yet confirmed removed, in safe deletion order.
    pub fn live_resources(&self, run: &RunId) -> JournalResult<Vec<ResourceRecord>> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT kind, name, purpose, status FROM resources
             WHERE run_id = ?1 AND status != 'removed' ORDER BY rowid DESC",
        )?;
        let rows = statement.query_map(params![run.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut records = Vec::new();
        for row in rows {
            let (kind, name, purpose, status) = row?;
            records.push(ResourceRecord {
                kind: match kind.as_str() {
                    "container" => ResourceKind::Container,
                    "network" => ResourceKind::Network,
                    "volume" => ResourceKind::Volume,
                    other => {
                        return Err(JournalError::Corrupt(format!("resource kind {other:?}")));
                    }
                },
                name,
                purpose,
                status: if status == "created" {
                    ResourceStatus::Created
                } else {
                    ResourceStatus::Intended
                },
            });
        }
        // Stable sort keeps newest-first within each kind.
        records.sort_by_key(|r| r.kind);
        Ok(records)
    }
}

const RUN_COLUMNS: &str =
    "run_id, project, state, created_at, updated_at, request, verdict, message, cancel_requested";

fn read_run(row: &Row<'_>) -> rusqlite::Result<JournalResult<RunRecord>> {
    let id: String = row.get(0)?;
    let state: String = row.get(2)?;
    let (Ok(run_id), Ok(state)) = (id.parse::<RunId>(), state.parse::<RunState>()) else {
        return Ok(Err(JournalError::Corrupt(format!("run row {id:?}"))));
    };
    Ok(Ok(RunRecord {
        run_id,
        project: row.get(1)?,
        state,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        request: row.get(5)?,
        verdict: row.get(6)?,
        message: row.get(7)?,
        cancel_requested: row.get(8)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(dir: &Path) -> Journal {
        Journal::open(dir, &"inst-1".parse().unwrap()).unwrap()
    }

    fn run_id() -> RunId {
        "lb-1".parse().unwrap()
    }

    #[test]
    fn state_survives_reopening_and_the_install_id_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        {
            let j = journal(dir.path());
            j.create_run(&run_id(), "p", "{}").unwrap();
            j.transition(&run_id(), RunState::Preflight, "go").unwrap();
            j.record_resource(
                &run_id(),
                ResourceKind::Volume,
                "v",
                "x",
                ResourceStatus::Intended,
            )
            .unwrap();
        }
        let j = Journal::open(dir.path(), &"inst-2".parse().unwrap()).unwrap();
        assert_eq!(j.install_id().as_str(), "inst-1");
        assert_eq!(j.run(&run_id()).unwrap().state, RunState::Preflight);
        let live = j.live_resources(&run_id()).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].status, ResourceStatus::Intended);
    }

    #[test]
    fn audit_an_unrelated_directory_is_never_taken_over() {
        // `--state-dir /tmp` as root used to set /tmp to 0700.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("somebody-elses-file"), b"x").unwrap();
        #[cfg(unix)]
        let set = |mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        #[cfg(unix)]
        set(0o755);
        let result = Journal::open(dir.path(), &"inst-1".parse().unwrap());
        assert!(result.is_err(), "opened a foreign, non-empty directory");
        assert!(!dir.path().join("journal.db").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755, "permissions were changed");
        }
    }

    #[test]
    fn illegal_transitions_are_not_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let j = journal(dir.path());
        j.create_run(&run_id(), "p", "{}").unwrap();
        assert!(j.transition(&run_id(), RunState::Completed, "").is_err());
        assert_eq!(j.run(&run_id()).unwrap().state, RunState::Created);
        assert!(j.events(&run_id()).unwrap().is_empty());
    }

    #[test]
    fn locks_conflict_while_held_and_free_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let first = journal(dir.path());
        let second = journal(dir.path());
        let held = first.lock_deployment("../weird/name").unwrap();
        assert!(matches!(
            second.lock_deployment("../weird/name"),
            Err(JournalError::Locked { .. })
        ));
        second.lock_deployment("other").unwrap();
        drop(held);
        second.lock_deployment("../weird/name").unwrap();
    }

    #[test]
    fn orphan_detection_follows_the_run_lock() {
        let dir = tempfile::tempdir().unwrap();
        let j = journal(dir.path());
        let lock = j.lock_run(&run_id()).unwrap();
        assert!(!j.is_orphaned(&run_id()).unwrap());
        drop(lock);
        assert!(j.is_orphaned(&run_id()).unwrap());
    }

    #[test]
    fn removal_order_is_containers_then_networks_then_volumes() {
        let dir = tempfile::tempdir().unwrap();
        let j = journal(dir.path());
        j.create_run(&run_id(), "p", "{}").unwrap();
        for (kind, name) in [
            (ResourceKind::Volume, "v1"),
            (ResourceKind::Network, "n"),
            (ResourceKind::Container, "c1"),
            (ResourceKind::Container, "c2"),
        ] {
            j.record_resource(&run_id(), kind, name, "t", ResourceStatus::Created)
                .unwrap();
        }
        j.record_resource(
            &run_id(),
            ResourceKind::Volume,
            "v1",
            "t",
            ResourceStatus::Removed,
        )
        .unwrap();
        let names: Vec<_> = j
            .live_resources(&run_id())
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["c2", "c1", "n"]);
    }

    #[test]
    fn finished_runs_cannot_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let j = journal(dir.path());
        j.create_run(&run_id(), "p", "{}").unwrap();
        assert!(j.request_cancel(&run_id()).unwrap());
        j.transition(&run_id(), RunState::Cancelled, "").unwrap();
        assert!(!j.request_cancel(&run_id()).unwrap());
    }
}

#[cfg(test)]
#[cfg(unix)]
mod ownership_tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_state_directory_owned_by_someone_else_is_refused_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let theirs = temp.path().join("prepared");
        std::fs::create_dir(&theirs).unwrap();
        std::fs::set_permissions(&theirs, std::fs::Permissions::from_mode(0o755)).unwrap();
        let owner = std::fs::metadata(&theirs).unwrap().uid();

        let error = claim_state_dir(&theirs, Some(owner + 1)).unwrap_err();
        assert!(
            matches!(error, JournalError::ForeignStateDirectory(_)),
            "{error}"
        );
        assert_eq!(mode(&theirs), 0o755);
        claim_state_dir(&theirs, Some(owner)).unwrap();
        assert_eq!(mode(&theirs), 0o700);
    }

    #[test]
    fn a_link_planted_by_someone_else_is_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = temp.path().join("link");
        symlink(&target, &link).unwrap();
        let owner = std::fs::metadata(&target).unwrap().uid();
        // Both belong to this user here; the check reads the link itself too.
        claim_state_dir(&link, Some(owner)).unwrap();
        assert!(claim_state_dir(&link, Some(owner + 1)).is_err());
    }

    #[test]
    fn the_current_user_is_known_on_linux() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            effective_user(),
            Some(std::fs::metadata(temp.path()).unwrap().uid())
        );
    }
}
