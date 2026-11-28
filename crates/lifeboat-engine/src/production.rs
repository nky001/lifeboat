//! Database sessions Lifeboat opens in production.
//!
//! A command started with `docker exec` keeps running after its caller stops
//! listening, so abandoning an export does not end it: it carries on loading the
//! database, and holds locks while it does. The server has to be told.
//!
//! Every connection is therefore named after its run, and written down before it
//! is opened. The record is removed once the exports succeed. If it is still
//! there when a run ends, however it ends, those sessions are terminated.

use std::path::Path;
use std::time::Duration;

use lifeboat_core::ids::RunId;
use lifeboat_core::runtime::{ContainerRuntime, ContainerStatus, ExecRequest};
use serde::{Deserialize, Serialize};

use crate::snapshot::write_private;
use crate::{EngineError, EngineResult};

const RECORD: &str = "production-sessions.json";
/// Name of the connection that ends the others, so that it cannot match itself.
const STOPPER: &str = "lifeboat-stop";
/// An export that was just started may not have connected yet, so one empty
/// answer is not proof.
const QUIET_ANSWERS: u32 = 2;
const ATTEMPTS: u32 = 20;
const PAUSE: Duration = Duration::from_millis(500);

/// A production database Lifeboat is about to connect to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Session {
    pub(crate) service: String,
    pub(crate) container: String,
    pub(crate) user: String,
    pub(crate) database: String,
}

/// What happened to the recorded sessions.
#[derive(Debug, Default)]
pub(crate) struct Stopped {
    /// Services whose sessions are confirmed gone.
    pub(crate) ended: Vec<String>,
    /// Sessions that may still be running, each explained.
    pub(crate) stuck: Vec<String>,
}

/// The `PGAPPNAME` of a run. Run IDs contain no quoting characters.
fn application_name(run: &RunId) -> String {
    format!("lifeboat/{run}")
}

/// A command to run in a production database container, named after the run.
pub(crate) fn request<I, S>(run: &RunId, command: I) -> ExecRequest
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut request = ExecRequest::new(command);
    request.env = vec![format!("PGAPPNAME={}", application_name(run))];
    request
}

/// Writes down what is about to be opened. Must happen before it is.
pub(crate) fn record(run_dir: &Path, sessions: &[Session]) -> EngineResult<()> {
    let path = run_dir.join(RECORD);
    let encoded = serde_json::to_vec(sessions).map_err(|e| EngineError::io(&path, e))?;
    write_private(&path, &encoded)
}

/// Removes the record once nothing can be left running.
pub(crate) fn forget(run_dir: &Path) -> EngineResult<()> {
    let path = run_dir.join(RECORD);
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(EngineError::io(&path, e)),
        _ => Ok(()),
    }
}

fn recorded(run_dir: &Path) -> EngineResult<Vec<Session>> {
    let path = run_dir.join(RECORD);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| EngineError::io(&path, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(EngineError::io(&path, e)),
    }
}

/// Ends every session still recorded for a run. The record is kept unless all of
/// them are confirmed gone, so that a later cleanup tries again.
pub(crate) async fn stop(
    runtime: &dyn ContainerRuntime,
    run_dir: &Path,
    run: &RunId,
) -> EngineResult<Stopped> {
    let mut outcome = Stopped::default();
    for session in recorded(run_dir)? {
        match terminate(runtime, &session, run).await {
            Ok(()) => outcome.ended.push(session.service),
            Err(reason) => outcome.stuck.push(format!(
                "database session {} in service {} may still be running: {reason}",
                application_name(run),
                session.service
            )),
        }
    }
    if outcome.stuck.is_empty() {
        forget(run_dir)?;
    }
    Ok(outcome)
}

async fn terminate(
    runtime: &dyn ContainerRuntime,
    session: &Session,
    run: &RunId,
) -> Result<(), String> {
    let state = runtime
        .inspect_container(&session.container)
        .await
        .map_err(|e| e.to_string())?;
    // Nothing can be running in a container that is gone or has stopped. A paused
    // or restarting one is not that: asking it fails, and the record is kept.
    if state.is_none_or(|s| matches!(s.status, ContainerStatus::Created | ContainerStatus::Exited))
    {
        return Ok(());
    }
    let sql = format!(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity \
         WHERE application_name = '{}'",
        application_name(run)
    );
    let mut quiet = 0;
    for _ in 0..ATTEMPTS {
        let mut command = ExecRequest::new([
            "psql",
            "--no-psqlrc",
            "--no-password",
            "--tuples-only",
            "--no-align",
            "--username",
            &session.user,
            "--dbname",
            &session.database,
            "--command",
            &sql,
        ]);
        command.env = vec![format!("PGAPPNAME={STOPPER}")];
        command.timeout = Duration::from_secs(30);
        let output = runtime
            .exec(&session.container, command)
            .await
            .map_err(|e| e.to_string())?;
        if output.exit_code != 0 {
            return Err(output.stderr_text().trim().to_owned());
        }
        if output.stdout_text().trim() == "0" {
            quiet += 1;
            if quiet == QUIET_ANSWERS {
                return Ok(());
            }
        } else {
            quiet = 0;
        }
        tokio::time::sleep(PAUSE).await;
    }
    Err("it did not end".into())
}
