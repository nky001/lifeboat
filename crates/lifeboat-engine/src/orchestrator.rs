//! Durable, cancellable execution of a run.
//!
//! Cancellation drops the in-flight pipeline future wherever it is. That is safe
//! because every resource was journaled before it was created, so cleanup finds
//! it whether or not its creation ever returned.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lifeboat_config::{RollbackMode, Strategy};
use lifeboat_core::deployment::ServiceRole;
use lifeboat_core::evidence::{Category, Observation, Side};
use lifeboat_core::ids::RunId;
use lifeboat_core::lifecycle::RunState;
use lifeboat_core::ownership::is_owned_by;
use lifeboat_core::report::{
    ConsistencyReport, EnvironmentInfo, REPORT_SCHEMA_VERSION, RollbackReport, RollbackStatus,
    RunReport, ServiceVersions, TimelineEntry, UpgradeReport,
};
use lifeboat_core::runtime::ContainerRuntime;
use lifeboat_core::verdict::{Coverage, Finding, FindingKind, Verdict, classify};
use lifeboat_journal::Journal;
use lifeboat_verify::database::PostgresTarget;
use lifeboat_verify::differential::{Policy, Thresholds, assess_rollback, compare};
use tokio_util::sync::CancellationToken;

use crate::isolation;
use crate::plan::{Plan, resolve_images};
use crate::production::{self, Stopped};
use crate::provision::{CleanupReport, Provisioner, cleanup_run};
use crate::rehearsal::{self, Context, ToolImages};
use crate::rollback::{self, NotTested};
use crate::snapshot::{self, Snapshot};
use crate::upgrade::runbook::{self, NewImage, Runbook};
use crate::upgrade::{self, procedure};
use crate::{EngineError, EngineResult, collect};

const CANCEL_POLL: Duration = Duration::from_millis(500);
/// Report file inside the run directory.
pub const REPORT_FILE: &str = "report.json";

/// Receives progress for display. Implementations must not block.
pub trait Progress: Send + Sync + std::fmt::Debug {
    /// The run entered a state.
    fn state(&self, state: RunState);
    /// A step within the state.
    fn step(&self, message: &str);
}

/// Discards progress.
#[derive(Debug, Default, Clone, Copy)]
pub struct SilentProgress;

impl Progress for SilentProgress {
    fn state(&self, _: RunState) {}
    fn step(&self, _: &str) {}
}

/// The result of an execution.
#[derive(Debug)]
pub struct Outcome {
    /// The report, also written to the run directory.
    pub report: RunReport,
    /// What cleanup did.
    pub cleanup: CleanupReport,
    /// Resources were deliberately kept for debugging.
    pub retained: bool,
    /// The directory holding the upgrade script, when one was written.
    pub script: Option<PathBuf>,
}

/// What the rollback rehearsal produced.
#[derive(Debug)]
enum RollbackOutcome {
    /// It could not be carried out, or there was nothing to test.
    NotTested(NotTested),
    /// The previous versions ran on the upgraded data.
    Observed(Observation),
}

/// Evidence gathered so far. Kept outside the pipeline future so that it
/// survives cancellation.
#[derive(Debug, Default)]
struct Gathered {
    snapshot: Option<Snapshot>,
    isolation: Vec<String>,
    baseline: Option<Observation>,
    candidate: Option<Observation>,
    rollback: Option<RollbackOutcome>,
    /// What the upgraded database held before and after the move.
    inventory_before: Vec<String>,
    inventory_after: Vec<String>,
    restore_ms: Option<u64>,
    start_ms: Option<u64>,
}

/// Executes runs.
#[derive(Debug, Clone)]
pub struct Engine {
    /// Container runtime.
    pub runtime: Arc<dyn ContainerRuntime>,
    /// Journal.
    pub journal: Arc<Journal>,
    /// Progress sink.
    pub progress: Arc<dyn Progress>,
}

/// A fresh run ID: sortable by time, with a random-enough suffix.
pub fn new_run_id() -> EngineResult<RunId> {
    let now = jiff::Timestamp::now();
    let stamp: String = now
        .to_string()
        .chars()
        .filter(char::is_ascii_digit)
        .take(14)
        .collect();
    let seed = format!("{now:?}-{}", std::process::id());
    let suffix = &blake3::hash(seed.as_bytes()).to_hex()[..6];
    format!("{stamp}-{suffix}")
        .parse()
        .map_err(|e| EngineError::Blocked(format!("cannot create a run id: {e}")))
}

impl Engine {
    fn provisioner<'a>(&'a self, run: &'a RunId) -> Provisioner<'a> {
        Provisioner {
            runtime: self.runtime.as_ref(),
            journal: &self.journal,
            run,
        }
    }

    fn enter(&self, run: &RunId, state: RunState, detail: &str) -> EngineResult<()> {
        self.journal.transition(run, state, detail)?;
        self.progress.state(state);
        Ok(())
    }

    /// Marks runs whose process died as `INTERRUPTED`, so that they can be
    /// resumed or cleaned up. Returns the runs that were found.
    pub fn reconcile(&self) -> EngineResult<Vec<RunId>> {
        let mut found = Vec::new();
        for record in self.journal.runs(1000)? {
            if !record.state.is_terminal()
                && record.state != RunState::Interrupted
                && self.journal.is_orphaned(&record.run_id)?
            {
                self.journal.transition(
                    &record.run_id,
                    RunState::Interrupted,
                    "the process executing this run is gone",
                )?;
                found.push(record.run_id);
            }
        }
        Ok(found)
    }

    /// Starts a new run. `request` is stored for resume and must contain no
    /// secrets.
    pub async fn execute(
        &self,
        plan: Plan,
        run: RunId,
        request: &str,
        cancel: CancellationToken,
    ) -> EngineResult<Outcome> {
        if !plan.assessment.is_rehearsable() {
            return Err(EngineError::Blocked("the plan has safety blockers".into()));
        }
        let _deployment = self.journal.lock_deployment(&plan.project)?;
        let _running = self.journal.lock_run(&run)?;
        self.journal.create_run(&run, &plan.project, request)?;
        self.drive(plan, run, cancel, None).await
    }

    /// Resumes an interrupted run from its completed snapshot.
    pub async fn resume(
        &self,
        mut plan: Plan,
        run: RunId,
        cancel: CancellationToken,
    ) -> EngineResult<Outcome> {
        self.reconcile()?;
        let _deployment = self.journal.lock_deployment(&plan.project)?;
        let _running = self.journal.lock_run(&run)?;
        let record = self.journal.run(&run)?;
        if !record.state.is_resumable() {
            return Err(EngineError::Blocked(format!(
                "run {run} is {} and cannot be resumed",
                record.state
            )));
        }
        let run_dir = self.journal.run_dir(&run)?;
        let Some(snapshot) = snapshot::load(&run_dir)? else {
            return Err(EngineError::Blocked(format!(
                "run {run} stopped before its snapshot completed; run `lifeboat cleanup {run}` \
                 and start again"
            )));
        };
        // Resolve exactly the images recorded in the plan; refuse any drift.
        resolve_images(self.runtime.as_ref(), &mut plan, true, &[]).await?;
        if plan.fingerprint() != snapshot.fingerprint {
            return Err(EngineError::Blocked(
                "the deployment, configuration or images changed since the snapshot; start a \
                 new run"
                    .into(),
            ));
        }
        for source in &snapshot.sources {
            let owned = self
                .runtime
                .inspect_volume(&source.volume)
                .await?
                .is_some_and(|v| is_owned_by(&v.labels, self.journal.install_id(), &run));
            if !owned {
                return Err(EngineError::Blocked(format!(
                    "snapshot volume {} is missing or was not created by this run",
                    source.volume
                )));
            }
        }
        let sessions = self.stop_production_sessions(&run).await;
        if !sessions.stuck.is_empty() {
            return Err(EngineError::Blocked(sessions.stuck.join("; ")));
        }
        let leftovers = cleanup_run(self.provisioner(&run), &|p| p.starts_with("snap-")).await?;
        if !leftovers.is_complete() {
            return Err(EngineError::Blocked(format!(
                "could not remove leftovers of the interrupted attempt: {:?} {:?}",
                leftovers.failed, leftovers.refused
            )));
        }
        self.journal.clear_cancel(&run)?;
        self.drive(plan, run, cancel, Some(snapshot)).await
    }

    async fn drive(
        &self,
        plan: Plan,
        run: RunId,
        cancel: CancellationToken,
        resumed: Option<Snapshot>,
    ) -> EngineResult<Outcome> {
        let started_at = self.journal.run(&run)?.created_at;
        let gathered = Mutex::new(Gathered::default());
        let mut plan = plan;

        let watcher = {
            let journal = Arc::clone(&self.journal);
            let run = run.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                loop {
                    if journal.run(&run).is_ok_and(|r| r.cancel_requested) {
                        cancel.cancel();
                        break;
                    }
                    tokio::time::sleep(CANCEL_POLL).await;
                }
            })
        };

        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(EngineError::Cancelled),
            result = self.pipeline(&mut plan, &run, resumed, &gathered) => result,
        };
        watcher.abort();

        let gathered = gathered
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        self.conclude(plan, run, started_at, gathered, result).await
    }

    async fn pipeline(
        &self,
        plan: &mut Plan,
        run: &RunId,
        resumed: Option<Snapshot>,
        gathered: &Mutex<Gathered>,
    ) -> EngineResult<()> {
        let store = || gathered.lock().unwrap_or_else(PoisonError::into_inner);
        let provisioner = self.provisioner(run);
        let run_dir: PathBuf = self.journal.run_dir(run)?;
        let step = |message: &str| self.progress.step(message);

        let resuming = resumed.is_some();
        if !resuming {
            self.enter(run, RunState::Preflight, "resolving images")?;
        }
        let helper_ref = plan.config.images.helper.clone();
        let probe_ref = plan.config.images.probe.clone();
        let helpers = resolve_images(
            self.runtime.as_ref(),
            plan,
            true,
            &[&helper_ref, &probe_ref],
        )
        .await?;
        let [helper, probe] = helpers.as_slice() else {
            return Err(EngineError::Blocked(
                "Lifeboat's helper or probe image is not available".into(),
            ));
        };
        let tools = ToolImages {
            helper: helper.id.clone(),
            probe: probe.id.clone(),
        };
        if let Some(blocker) = plan.assessment.blockers().next() {
            return Err(EngineError::Blocked(format!(
                "{}: {}",
                blocker.code, blocker.message
            )));
        }
        let plan: &Plan = plan;

        let snapshot = match resumed {
            Some(snapshot) => {
                self.enter(
                    run,
                    RunState::SnapshotReady,
                    "resumed from the existing snapshot",
                )?;
                snapshot
            }
            None => {
                self.enter(run, RunState::Capturing, "reading production, read-only")?;
                let snapshot =
                    snapshot::capture(provisioner, plan, &run_dir, &tools.helper, &step).await?;
                self.enter(
                    run,
                    RunState::SnapshotReady,
                    &format!("consistency: {}", snapshot.consistency),
                )?;
                snapshot
            }
        };
        store().snapshot = Some(snapshot.clone());
        let manifests = snapshot::source_manifests(&run_dir, &snapshot)?;
        let context = Context {
            provisioner,
            plan,
            snapshot: &snapshot,
            manifests: &manifests,
            run_dir: &run_dir,
            tools: &tools,
        };
        let parallel = plan.config.rehearsal.strategy == Strategy::Parallel;

        self.enter(
            run,
            RunState::BaselineStarting,
            "starting the current versions",
        )?;
        let mut baseline = rehearsal::prepare(context, Side::Baseline).await?;
        store().isolation = baseline.network.verified.clone();
        let mut candidate = None;
        if parallel {
            let mut other = rehearsal::prepare(context, Side::Candidate).await?;
            let (first, second) = tokio::join!(
                rehearsal::start(context, &mut baseline, &step),
                rehearsal::start(context, &mut other, &step),
            );
            first?;
            second?;
            candidate = Some(other);
        } else {
            rehearsal::start(context, &mut baseline, &step).await?;
        }

        self.enter(
            run,
            RunState::BaselineVerifying,
            "collecting baseline evidence",
        )?;
        let observation = collect::observe(context, &baseline, &step).await?;
        // Checked after collecting, so that it covers the whole observation.
        isolation::ensure_undisturbed(provisioner, &baseline.network).await?;
        store().baseline = Some(observation);
        store().inventory_before = std::mem::take(&mut baseline.inventory);
        if !parallel && !self.keeps_environments(plan) {
            rehearsal::teardown(provisioner, Side::Baseline).await?;
        }

        self.enter(run, RunState::CandidateStarting, "preparing the candidate")?;
        let mut candidate = match candidate {
            Some(environment) => environment,
            None => rehearsal::prepare(context, Side::Candidate).await?,
        };
        self.enter(
            run,
            RunState::UpgradeRunning,
            "starting the candidate versions",
        )?;
        if !parallel {
            rehearsal::start(context, &mut candidate, &step).await?;
        }
        self.enter(
            run,
            RunState::CandidateVerifying,
            "collecting candidate evidence",
        )?;
        let observation = collect::observe(context, &candidate, &step).await?;
        isolation::ensure_undisturbed(provisioner, &candidate.network).await?;
        store().candidate = Some(observation);
        {
            let mut gathered = store();
            gathered.inventory_after = candidate.inventory.clone();
            gathered.restore_ms = candidate.restore_ms;
            gathered.start_ms = candidate.startup_ms;
        }

        if plan.config.rehearsal.rollback.is_enabled() {
            let outcome = self
                .rehearse_rollback(context, &candidate, parallel, &run_dir)
                .await?;
            store().rollback = Some(outcome);
        }
        Ok(())
    }

    /// Starts the previous versions on the data the upgrade produced.
    ///
    /// Anything that stops the rollback from being tested is recorded as such
    /// rather than failing the run, so that a good upgrade result is never lost
    /// to a problem in this optional stage. Isolation problems are the exception:
    /// they block, as they do everywhere.
    async fn rehearse_rollback(
        &self,
        context: Context<'_>,
        candidate: &rehearsal::Environment,
        parallel: bool,
        run_dir: &std::path::Path,
    ) -> EngineResult<RollbackOutcome> {
        let plan = context.plan;
        let provisioner = context.provisioner;
        let step = |message: &str| self.progress.step(message);

        if let Err(skipped) = rollback::applicable(plan) {
            return Ok(RollbackOutcome::NotTested(skipped));
        }
        self.enter(
            provisioner.run,
            RunState::RollbackStarting,
            "exporting the upgraded data and starting the previous versions",
        )?;
        let exported = match rollback::export_upgraded_databases(
            self.runtime.as_ref(),
            plan,
            context.snapshot,
            candidate,
            run_dir,
            &step,
        )
        .await
        {
            Ok(Ok(databases)) => databases,
            Ok(Err(skipped)) => return Ok(RollbackOutcome::NotTested(skipped)),
            Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
            Err(error) => {
                return Ok(RollbackOutcome::NotTested(NotTested {
                    status: RollbackStatus::Unverified,
                    reason: format!("The upgraded data could not be exported: {error}"),
                }));
            }
        };

        // Memory is the scarce resource: the upgraded environment has served its
        // purpose once its data is out.
        if !self.keeps_environments(plan) {
            rehearsal::teardown(provisioner, Side::Candidate).await?;
            if parallel {
                rehearsal::teardown(provisioner, Side::Baseline).await?;
            }
        }

        let upgraded = rollback::upgraded(context.snapshot, exported);
        let context = Context {
            snapshot: &upgraded,
            ..context
        };
        // Creating the network verifies isolation first; a failure blocks the run.
        let mut previous = rehearsal::prepare(context, Side::Rollback).await?;
        let observed: EngineResult<Observation> = async {
            rehearsal::start(context, &mut previous, &step).await?;
            self.enter(
                provisioner.run,
                RunState::RollbackVerifying,
                "collecting evidence from the previous versions",
            )?;
            collect::observe(context, &previous, &step).await
        }
        .await;
        isolation::ensure_undisturbed(provisioner, &previous.network).await?;
        match observed {
            Ok(observation) => Ok(RollbackOutcome::Observed(observation)),
            Err(EngineError::Cancelled) => Err(EngineError::Cancelled),
            Err(error) => Ok(RollbackOutcome::NotTested(NotTested {
                status: RollbackStatus::Unverified,
                reason: format!("The previous versions could not be started: {error}"),
            })),
        }
    }

    /// With `keep_on_failure` the verdict is unknown until the end, so nothing is
    /// torn down early.
    fn keeps_environments(&self, plan: &Plan) -> bool {
        plan.config.rehearsal.keep_on_failure
    }

    async fn conclude(
        &self,
        plan: Plan,
        run: RunId,
        started_at: String,
        gathered: Gathered,
        result: EngineResult<()>,
    ) -> EngineResult<Outcome> {
        let (verdict, terminal, summary, findings, coverage, rollback) = match &result {
            Ok(()) => {
                self.enter(&run, RunState::Comparing, "comparing evidence")?;
                let (findings, coverage, rollback) = analyse(&plan, &gathered);
                let verdict = if gathered.baseline.is_some() && gathered.candidate.is_some() {
                    classify(&findings, &coverage)
                } else {
                    Verdict::Inconclusive
                };
                let summary = summarize(verdict, &findings, &coverage);
                self.enter(&run, RunState::Reporting, verdict.as_str())?;
                (
                    verdict,
                    RunState::Completed,
                    summary,
                    findings,
                    coverage,
                    rollback,
                )
            }
            Err(error) => {
                let (verdict, terminal) = match error {
                    EngineError::Cancelled => (Verdict::Cancelled, RunState::Cancelled),
                    EngineError::Blocked(_) => (Verdict::Blocked, RunState::Blocked),
                    _ => (Verdict::Blocked, RunState::Failed),
                };
                let summary = plan.redactor.redact(&match error {
                    EngineError::Cancelled => "The run was cancelled before it finished.".into(),
                    other => format!("The rehearsal could not continue: {other}"),
                });
                (
                    verdict,
                    terminal,
                    summary,
                    plan.advisories.clone(),
                    Coverage::default(),
                    None,
                )
            }
        };

        self.enter(&run, RunState::Cleaning, "removing rehearsal resources")?;
        let retain = plan.config.rehearsal.keep_on_failure && verdict != Verdict::Pass;
        let run_dir = self.journal.run_dir(&run)?;
        // First, and even when the rehearsal is kept: this one is in production.
        let sessions = self.stop_production_sessions(&run).await;
        let mut cleanup = if retain {
            CleanupReport::default()
        } else {
            let report = cleanup_run(self.provisioner(&run), &|_| false).await?;
            if report.is_complete() {
                remove_snapshot_files(&run_dir)?;
            }
            report
        };
        cleanup.failed.extend(sessions.stuck);

        let mut production_access = vec![format!(
            "listed the containers of project {} and inspected images",
            plan.project
        )];
        if let Some(snapshot) = &gathered.snapshot {
            production_access.extend(snapshot.production_access.iter().cloned());
        }
        production_access.extend(sessions.ended.iter().map(|service| {
            format!("ended Lifeboat's own unfinished database sessions in {service}")
        }));

        let script = match &plan.upgrade {
            Some(_) if verdict == Verdict::Pass => Some(write_script(&plan, &run, &run_dir)?),
            _ => None,
        };
        let upgrade = upgrade_report(&plan, &gathered, script.is_some());

        self.enter(&run, terminal, verdict.as_str())?;
        self.journal
            .set_outcome(&run, Some(verdict.as_str()), &summary)?;

        let report = RunReport {
            schema_version: REPORT_SCHEMA_VERSION.into(),
            lifeboat_version: env!("CARGO_PKG_VERSION").into(),
            run_id: run.to_string(),
            project: plan.project.clone(),
            started_at,
            finished_at: jiff::Timestamp::now().to_string(),
            verdict,
            summary,
            services: versions(&plan),
            excluded_services: plan
                .config
                .rehearsal
                .exclude_services
                .iter()
                .cloned()
                .collect(),
            adapters: plan
                .adapters
                .iter()
                .map(|a| {
                    let maturity = if a.validated {
                        "validated"
                    } else {
                        "experimental"
                    };
                    format!("{} on {} ({maturity})", a.adapter, a.service)
                })
                .collect(),
            environment: EnvironmentInfo {
                engine_version: plan.engine.version.clone(),
                architecture: plan.engine.architecture.clone(),
                strategy: format!("{:?}", plan.config.rehearsal.strategy).to_lowercase(),
            },
            consistency: gathered.snapshot.as_ref().map_or_else(
                || ConsistencyReport {
                    classification: "not captured".into(),
                    reasons: Vec::new(),
                },
                |s| ConsistencyReport {
                    classification: s.consistency.clone(),
                    reasons: s.consistency_reasons.clone(),
                },
            ),
            preflight: plan.assessment.issues.clone(),
            isolation: gathered.isolation,
            coverage,
            findings,
            baseline: gathered.baseline,
            candidate: gathered.candidate,
            rollback,
            upgrade,
            production_access,
            timeline: self
                .journal
                .events(&run)?
                .into_iter()
                .map(|e| TimelineEntry {
                    at: e.at,
                    state: e.state,
                    detail: plan.redactor.redact(&e.detail),
                })
                .collect(),
        };
        let encoded =
            serde_json::to_vec_pretty(&report).map_err(|e| EngineError::io(&run_dir, e))?;
        snapshot::write_private(&run_dir.join(REPORT_FILE), &encoded)?;
        Ok(Outcome {
            report,
            cleanup,
            retained: retain,
            script,
        })
    }

    /// Ends database sessions a run left open in production. Never fails the
    /// caller: whatever cannot be ended is returned, to be shown to the user.
    async fn stop_production_sessions(&self, run: &RunId) -> Stopped {
        let stopped = match self.journal.run_dir(run) {
            Ok(dir) => production::stop(self.runtime.as_ref(), &dir, run).await,
            Err(error) => Err(error.into()),
        };
        stopped.unwrap_or_else(|error| Stopped {
            ended: Vec::new(),
            stuck: vec![format!(
                "database sessions of run {run} could not be checked: {error}"
            )],
        })
    }

    /// Requests cancellation. A live run stops itself; an orphaned one is cleaned
    /// up here.
    pub async fn cancel(&self, run: &RunId) -> EngineResult<Option<CleanupReport>> {
        if self.journal.is_orphaned(run)? {
            return self.cleanup(run).await.map(Some);
        }
        self.journal.request_cancel(run)?;
        Ok(None)
    }

    /// Removes every resource and snapshot file of a run that is not executing.
    pub async fn cleanup(&self, run: &RunId) -> EngineResult<CleanupReport> {
        let record = self.journal.run(run)?;
        let _running = self.journal.lock_run(run)?;
        let sessions = self.stop_production_sessions(run).await;
        let mut report = cleanup_run(self.provisioner(run), &|_| false).await?;
        if report.is_complete() {
            remove_snapshot_files(&self.journal.run_dir(run)?)?;
        }
        report.failed.extend(sessions.stuck);
        if !record.state.is_terminal() && report.is_complete() {
            self.journal
                .transition(run, RunState::Cancelled, "cleaned up by request")?;
            self.journal
                .set_outcome(run, Some(Verdict::Cancelled.as_str()), "cleaned up")?;
        }
        Ok(report)
    }
}

/// Deletes the copies of production data.
fn remove_snapshot_files(run_dir: &std::path::Path) -> EngineResult<()> {
    let dir = snapshot::directory(run_dir);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(EngineError::io(&dir, e)),
    }
}

fn versions(plan: &Plan) -> Vec<ServiceVersions> {
    plan.services
        .iter()
        .map(|(name, s)| ServiceVersions {
            service: name.clone(),
            current: s.baseline.reference.clone(),
            current_id: s.baseline.id.clone().unwrap_or_default(),
            candidate: s.candidate.reference.clone(),
            candidate_id: s.candidate.id.clone().unwrap_or_default(),
        })
        .collect()
}

/// A logical restore cannot show whether an in-place server upgrade works.
fn database_upgrade_findings(plan: &Plan) -> Vec<Finding> {
    plan.services
        .values()
        .filter(|s| s.service.role == ServiceRole::Postgres)
        .filter(|s| s.baseline.id != s.candidate.id)
        // An upgrade by export and restore is exactly what was rehearsed.
        .filter(|s| {
            plan.upgrade
                .as_ref()
                .is_none_or(|u| u.service != s.service.name)
        })
        .map(|s| {
            let major = |reference: &str| {
                lifeboat_core::image::ImageRef::parse(reference)
                    .ok()
                    .and_then(|r| r.version())
                    .map(|v| v.major)
            };
            let before = major(&s.baseline.reference);
            let after = major(&s.candidate.reference);
            let same_major = before.is_some() && before == after;
            Finding {
                kind: if same_major {
                    FindingKind::ChangeForReview
                } else {
                    FindingKind::Unverifiable
                },
                category: Category::Database,
                blocking: !same_major,
                title: format!(
                    "{}: the in-place database upgrade was not rehearsed",
                    s.service.name
                ),
                evidence: format!(
                    "{} → {}. Data was restored from a logical export into a new data \
                     directory; production would reuse its existing one.",
                    s.baseline.reference, s.candidate.reference
                ),
                remediation: Some(
                    "Rehearse a move by export and restore with `lifeboat upgrade <service> \
                     --to <image>`, or plan pg_upgrade and check the image's data directory \
                     layout."
                        .into(),
                ),
            }
        })
        .collect()
}

/// Turns the rollback evidence into a report section and findings.
///
/// With `rollback = "require"` an unsafe rollback fails the run, and one that
/// could not be tested stops it from passing. Otherwise the result is reported
/// without changing the verdict.
fn rollback_report(
    plan: &Plan,
    gathered: &Gathered,
    findings: &mut Vec<Finding>,
    coverage: &mut Coverage,
) -> Option<RollbackReport> {
    let mode = plan.config.rehearsal.rollback;
    if !mode.is_enabled() {
        return None;
    }
    let required = mode == RollbackMode::Require;
    let report = match gathered.rollback.as_ref()? {
        RollbackOutcome::NotTested(skipped) => {
            if required && skipped.status == RollbackStatus::Unverified {
                findings.push(Finding {
                    kind: FindingKind::Unverifiable,
                    category: Category::Infrastructure,
                    blocking: true,
                    title: "Rollback: could not be verified".into(),
                    evidence: plan.redactor.redact(&skipped.reason),
                    remediation: Some(
                        "Rollback is required (rehearsal.rollback = \"require\"), so a rollback \
                         that cannot be tested stops the run from passing. Fix the cause above, \
                         or use rollback = \"check\" to report it without failing."
                            .into(),
                    ),
                });
            }
            RollbackReport {
                status: skipped.status,
                summary: plan.redactor.redact(&skipped.reason),
                required,
                observation: None,
            }
        }
        RollbackOutcome::Observed(observation) => {
            let baseline = gathered.baseline.as_ref()?;
            let mut assessment = assess_rollback(baseline, observation, required);
            for finding in &mut assessment.findings {
                finding.evidence = plan.redactor.redact(&finding.evidence);
            }
            findings.append(&mut assessment.findings);
            coverage.not_verified.push(
                "Rollback: the previous versions started on the original copies of file \
                 volumes, not on files the upgrade changed."
                    .into(),
            );
            RollbackReport {
                status: assessment.status,
                summary: plan.redactor.redact(&assessment.summary),
                required,
                observation: Some(observation.clone()),
            }
        }
    };
    Some(report)
}

fn analyse(plan: &Plan, gathered: &Gathered) -> (Vec<Finding>, Coverage, Option<RollbackReport>) {
    let thresholds = &plan.config.performance;
    let (mut findings, mut coverage) = match (&gathered.baseline, &gathered.candidate) {
        (Some(baseline), Some(candidate)) => compare(
            baseline,
            candidate,
            &Policy {
                database: plan.verification.database.clone(),
                files: plan.verification.files.clone(),
                thresholds: Thresholds {
                    startup_ratio: thresholds.startup_ratio,
                    memory_ratio: thresholds.memory_ratio,
                    latency_ratio: thresholds.latency_ratio,
                },
            },
        ),
        _ => (Vec::new(), Coverage::default()),
    };
    for finding in &mut findings {
        finding.evidence = plan.redactor.redact(&finding.evidence);
    }
    findings.extend(database_upgrade_findings(plan));
    if let (Some(moved), true) = (&plan.upgrade, gathered.candidate.is_some()) {
        findings.extend(upgrade::inventory_findings(
            &moved.service,
            &gathered.inventory_before,
            &gathered.inventory_after,
        ));
    }
    coverage
        .not_verified
        .extend(uncompared_databases(plan, gathered));
    findings.extend(plan.advisories.iter().cloned());
    let rollback = rollback_report(plan, gathered, &mut findings, &mut coverage);
    findings.sort_by_key(|f| (!f.blocking, f.kind));
    if !plan.config.rehearsal.exclude_services.is_empty() {
        coverage.not_verified.push(format!(
            "Excluded services: {}.",
            plan.config
                .rehearsal
                .exclude_services
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    (findings, coverage, rollback)
}

/// Every database is copied and restored, but only each service's main database
/// is inspected.
fn uncompared_databases(plan: &Plan, gathered: &Gathered) -> Option<String> {
    let names: Vec<String> = gathered
        .snapshot
        .iter()
        .flat_map(|snapshot| &snapshot.databases)
        .filter(|dump| dump.database != "postgres")
        .filter(|dump| {
            plan.upgrade
                .as_ref()
                .is_none_or(|u| u.service != dump.service)
        })
        .filter(|dump| {
            plan.services.get(&dump.service).is_some_and(|planned| {
                PostgresTarget::from_service(&planned.service).database != dump.database
            })
        })
        .map(|dump| format!("{}/{}", dump.service, dump.database))
        .collect();
    (!names.is_empty())
        .then(|| format!("Databases restored but not compared: {}.", names.join(", ")))
}

/// Table and row totals of an inventory.
fn totals(inventory: &[String]) -> (u64, u64) {
    inventory
        .iter()
        .filter(|line| line.contains(": table "))
        .filter_map(|line| line.rsplit_once(" rows=")?.1.parse::<u64>().ok())
        .fold((0, 0), |(tables, rows), n| (tables + 1, rows + n))
}

fn upgrade_report(plan: &Plan, gathered: &Gathered, script_written: bool) -> Option<UpgradeReport> {
    let service = &plan.upgrade.as_ref()?.service;
    let planned = plan.services.get(service)?;
    let snapshot = gathered.snapshot.as_ref()?;
    let (tables, rows) = totals(&gathered.inventory_after);
    let databases = snapshot
        .databases
        .iter()
        .filter(|d| &d.service == service)
        .count();
    Some(UpgradeReport {
        service: service.clone(),
        from: planned.baseline.reference.clone(),
        to: planned.candidate.reference.clone(),
        databases: databases as u64,
        tables,
        rows,
        export_ms: snapshot.export_ms,
        restore_ms: gathered.restore_ms,
        start_ms: gathered.start_ms,
        script_written,
    })
}

/// Writes the script for a passing upgrade into the run directory.
fn write_script(plan: &Plan, run: &RunId, run_dir: &std::path::Path) -> EngineResult<PathBuf> {
    let missing = || EngineError::Blocked("the upgrade script could not be generated".into());
    let moved = plan.upgrade.as_ref().ok_or_else(missing)?;
    let planned = plan.services.get(&moved.service).ok_or_else(missing)?;
    let target = PostgresTarget::from_service(&planned.service);
    let images: Vec<NewImage> = plan
        .services
        .values()
        .filter(|s| s.baseline.id != s.candidate.id)
        .filter_map(|s| {
            Some(NewImage {
                service: s.service.name.clone(),
                reference: s.candidate.reference.clone(),
                id: s.candidate.id.clone()?,
            })
        })
        .collect();
    let run = run.to_string();
    let files = runbook::render(&Runbook {
        run: &run,
        version: env!("CARGO_PKG_VERSION"),
        project: &plan.project,
        compose_files: &plan.compose_files,
        database: &planned.service,
        user: &target.user,
        primary: &target.database,
        old_image_id: planned.baseline.id.as_deref().ok_or_else(missing)?,
        new_images: &images,
        old_target: &moved.data_target,
        new_target: &procedure::new_data_target(
            &moved.data_target,
            planned.candidate.postgres_major,
            planned.service.env("PGDATA"),
        ),
        new_major: planned.candidate.postgres_major,
        lock_wait_secs: plan.config.snapshot.lock_wait_timeout_secs,
        wait_secs: plan.config.rehearsal.startup_timeout_secs,
    })
    .ok_or_else(missing)?;
    let dir = run_dir.join("upgrade");
    std::fs::create_dir_all(&dir).map_err(|e| EngineError::io(&dir, e))?;
    snapshot::write_private(&dir.join(runbook::SCRIPT_FILE), files.script.as_bytes())?;
    snapshot::write_private(&dir.join(runbook::COMPOSE_FILE), files.compose.as_bytes())?;
    Ok(dir)
}

fn summarize(verdict: Verdict, findings: &[Finding], coverage: &Coverage) -> String {
    let blocking: Vec<&Finding> = findings.iter().filter(|f| f.blocking).collect();
    let first = blocking.first().map(|f| f.title.as_str()).unwrap_or("");
    match verdict {
        Verdict::Pass => format!(
            "All {} mandatory checks passed. This covers only what is listed under \
             verification coverage and does not prove the upgrade safe.",
            coverage.mandatory_evaluated()
        ),
        Verdict::Fail => format!(
            "{} blocking problem(s) were observed. First: {first}.",
            blocking.len()
        ),
        Verdict::Inconclusive if blocking.is_empty() => {
            "No mandatory check reached a conclusion.".into()
        }
        Verdict::Inconclusive => format!(
            "{} condition(s) prevent a conclusion. First: {first}.",
            blocking.len()
        ),
        Verdict::Blocked => "The rehearsal could not safely continue.".into(),
        Verdict::Cancelled => "The run was cancelled.".into(),
    }
}

#[cfg(test)]
mod tests;
