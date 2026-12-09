//! Rehearsing a rollback.
//!
//! Many upgrades cannot be undone: a migration drops a column, or rewrites data
//! the previous version cannot read. After the candidate has run, the data it
//! produced is exported and the *current* versions are started on it. The result
//! answers the question teams ask only after an upgrade has gone wrong: can we go
//! back?
//!
//! Only copies are involved. The export runs inside the candidate's own
//! rehearsal database, never in production.

use std::time::Duration;

use lifeboat_core::report::RollbackStatus;
use lifeboat_verify::database::PostgresTarget;

use crate::plan::Plan;
use crate::rehearsal::Environment;
use crate::snapshot::{self, DatabaseDump, Snapshot, hash_file};
use crate::{EngineError, EngineResult};

const EXPORT_TIMEOUT: Duration = Duration::from_secs(6 * 3600);

/// Why a rollback cannot be rehearsed at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotTested {
    pub(crate) status: RollbackStatus,
    pub(crate) reason: String,
}

impl NotTested {
    fn new(status: RollbackStatus, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
        }
    }
}

/// Checks that there is something to roll back, and that the rehearsal can carry
/// it out.
pub(crate) fn applicable(plan: &Plan) -> Result<(), NotTested> {
    if plan
        .services
        .values()
        .all(|s| s.baseline.id == s.candidate.id)
    {
        return Err(NotTested::new(
            RollbackStatus::NotApplicable,
            "No image changes in this upgrade, so there is nothing to roll back.",
        ));
    }
    if plan.databases().next().is_none() {
        // Failing closed: a requirement that cannot be tested must not pass.
        return Err(NotTested::new(
            RollbackStatus::Unverified,
            "There is no PostgreSQL database to carry forward. The rollback rehearsal covers \
             database state, so this upgrade's rollback was not tested.",
        ));
    }
    Ok(())
}

/// Exports every database the snapshot captured from the candidate's rehearsal
/// servers, as they are after the upgrade. `Err` is the reason it could not be
/// done, for the report.
pub(crate) async fn export_upgraded_databases(
    runtime: &dyn lifeboat_core::runtime::ContainerRuntime,
    plan: &Plan,
    snapshot: &Snapshot,
    candidate: &Environment,
    run_dir: &std::path::Path,
    progress: &(dyn Fn(&str) + Sync),
) -> EngineResult<Result<Vec<DatabaseDump>, NotTested>> {
    let dir = snapshot::directory(run_dir);
    let mut exported = Vec::new();
    for (service_index, planned) in plan.databases().enumerate() {
        let service = &planned.service.name;
        if let Some(reason) = candidate.startup_errors.get(service) {
            return Ok(Err(NotTested::new(
                RollbackStatus::Unverified,
                format!(
                    "The upgraded {service} did not start ({reason}), so there is no upgraded \
                     data to roll back from."
                ),
            )));
        }
        let Some(container) = candidate.containers.get(service) else {
            return Ok(Err(NotTested::new(
                RollbackStatus::Unverified,
                format!("The upgraded {service} was never started."),
            )));
        };
        let target = PostgresTarget::from_service(&planned.service);
        for (database_index, dump) in snapshot
            .databases
            .iter()
            .filter(|d| &d.service == service)
            .enumerate()
        {
            progress(&format!(
                "exporting the upgraded database {} of {service}",
                dump.database
            ));
            let file = format!("rollback-{service_index}-{database_index}.dump");
            let path = dir.join(&file);
            let _ = std::fs::remove_file(&path);
            let mut export = lifeboat_core::runtime::ExecRequest::new([
                "pg_dump",
                "--format=custom",
                "--no-password",
                "--username",
                &target.user,
                "--dbname",
                &dump.database,
            ]);
            export.stdout_file = Some(path.clone());
            export.timeout = EXPORT_TIMEOUT;
            let output = match runtime.exec(container, export).await {
                Ok(output) => output,
                Err(error) => {
                    return Ok(Err(NotTested::new(
                        RollbackStatus::Unverified,
                        format!(
                            "The upgraded database {} of {service} could not be exported: \
                             {error}",
                            dump.database
                        ),
                    )));
                }
            };
            if output.exit_code != 0 {
                return Ok(Err(NotTested::new(
                    RollbackStatus::Unverified,
                    format!(
                        "The upgraded database {} of {service} could not be exported: {}",
                        dump.database,
                        output.stderr_text().trim()
                    ),
                )));
            }
            let (bytes, blake3) = hash_file(path).await?;
            exported.push(DatabaseDump {
                service: service.clone(),
                database: dump.database.clone(),
                file,
                bytes,
                blake3,
            });
        }
    }
    if exported.is_empty() {
        return Err(EngineError::Blocked(
            "no database was exported for the rollback".into(),
        ));
    }
    Ok(Ok(exported))
}

/// The snapshot a rollback environment restores: the original files and roles,
/// with the databases as the upgrade left them.
pub(crate) fn upgraded(snapshot: &Snapshot, databases: Vec<DatabaseDump>) -> Snapshot {
    Snapshot {
        databases,
        ..snapshot.clone()
    }
}
