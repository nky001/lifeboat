//! Whole-pipeline tests against the in-memory runtime.

use std::sync::Arc;

use lifeboat_adapters::Registry;
use lifeboat_core::deployment::{Mount, MountKind};

use super::*;
use crate::build_plan;
use crate::testing::{FakeRuntime, PRODUCTION_CONTAINERS, PRODUCTION_VOLUMES, SECRET, deployment};

const CONFIG: &str = r#"
version = 1
[candidate.images]
web = "example/web:2"
[rehearsal]
stability_window_secs = 0
startup_timeout_secs = 10
[database]
protected_tables = ["public.docs"]
[[checks.http]]
id = "documents"
service = "web"
port = 8000
path = "/api/documents"
measure = [{ name = "documents", pointer = "/count", rule = "not_decreased" }]
"#;

struct Fixture {
    runtime: Arc<FakeRuntime>,
    engine: Engine,
    _dir: tempfile::TempDir,
}

fn fixture(runtime: FakeRuntime) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    for volume in PRODUCTION_VOLUMES {
        runtime.add_volume(volume, Default::default());
    }
    let runtime = Arc::new(runtime);
    let engine = Engine {
        runtime: runtime.clone(),
        journal: Arc::new(Journal::open(dir.path(), &"inst".parse().unwrap()).unwrap()),
        progress: Arc::new(SilentProgress),
    };
    Fixture {
        runtime,
        engine,
        _dir: dir,
    }
}

async fn plan(fixture: &Fixture, config: &str) -> Plan {
    build_plan(
        fixture.runtime.as_ref(),
        deployment(),
        lifeboat_config::parse(config).unwrap(),
        &Registry::builtin().unwrap(),
        &|_| None,
    )
    .await
    .unwrap()
}

fn run_id() -> RunId {
    "test-run".parse().unwrap()
}

async fn execute(fixture: &Fixture) -> Outcome {
    execute_with(fixture, CONFIG).await
}

async fn execute_with(fixture: &Fixture, config: &str) -> Outcome {
    let plan = plan(fixture, config).await;
    fixture
        .engine
        .execute(plan, run_id(), "{}", CancellationToken::new())
        .await
        .unwrap()
}

/// The standard configuration with a rollback mode switched on.
fn with_rollback(mode: &str) -> String {
    CONFIG.replace(
        "stability_window_secs = 0",
        &format!(
            "stability_window_secs = 0
rollback = \"{mode}\""
        ),
    )
}

/// The safety invariants that must hold however a run ends.
fn assert_production_untouched(runtime: &FakeRuntime) {
    let state = runtime.state();
    for volume in PRODUCTION_VOLUMES {
        assert!(state.volumes.contains_key(volume), "{volume} was removed");
    }
    for name in &state.removed {
        assert!(
            name.starts_with("lifeboat-"),
            "removed foreign resource {name}"
        );
    }
    for spec in &state.created {
        for mount in &spec.volumes {
            if PRODUCTION_VOLUMES.contains(&mount.volume.as_str()) {
                assert!(
                    mount.read_only,
                    "{} mounts production read-write",
                    spec.name
                );
                assert!(spec.network.is_none(), "{} has a network", spec.name);
            }
        }
        if let Some(network) = &spec.network {
            assert!(network.starts_with("lifeboat-"), "{network}");
        }
    }
    for command in &state.production_execs {
        let program = command.first().map(String::as_str).unwrap_or_default();
        assert!(
            ["psql", "pg_dump", "pg_dumpall"].contains(&program),
            "unexpected production exec {command:?}"
        );
    }
}

fn assert_nothing_left(runtime: &FakeRuntime) {
    let state = runtime.state();
    assert!(state.containers.is_empty(), "{:?}", state.containers.keys());
    assert!(state.networks.is_empty());
    assert_eq!(state.volumes.keys().collect::<Vec<_>>(), PRODUCTION_VOLUMES);
}

#[tokio::test(start_paused = true)]
async fn a_compatible_upgrade_passes_and_leaves_nothing_behind() {
    let fixture = fixture(FakeRuntime::default());
    let outcome = execute(&fixture).await;
    assert_eq!(
        outcome.report.verdict,
        Verdict::Pass,
        "{:#?}",
        outcome.report.findings
    );
    assert!(outcome.cleanup.is_complete());
    assert!(!outcome.report.isolation.is_empty());
    assert_eq!(outcome.report.consistency.classification, "best-effort");
    assert_nothing_left(&fixture.runtime);
    assert_production_untouched(&fixture.runtime);
    let record = fixture.engine.journal.run(&run_id()).unwrap();
    assert_eq!(record.state, RunState::Completed);
    let dir = fixture.engine.journal.run_dir(&run_id()).unwrap();
    assert!(
        !dir.join("snapshot").exists(),
        "production data was retained"
    );
    assert!(dir.join(REPORT_FILE).is_file());
}

#[tokio::test(start_paused = true)]
async fn healthy_containers_with_missing_documents_fail() {
    let fixture = fixture(FakeRuntime {
        documents: (12_480, 12_412),
        ..FakeRuntime::default()
    });
    let outcome = execute(&fixture).await;
    assert_eq!(outcome.report.verdict, Verdict::Fail);
    let candidate = outcome.report.candidate.as_ref().unwrap();
    assert!(
        candidate
            .checks
            .iter()
            .filter(|c| c.id.starts_with("infra:"))
            .all(|c| c.status == lifeboat_core::evidence::CheckStatus::Passed),
        "every container is healthy"
    );
    assert!(outcome.report.findings[0].evidence.contains("12412"));
    assert_production_untouched(&fixture.runtime);
}

#[tokio::test(start_paused = true)]
async fn secrets_never_reach_the_report() {
    let fixture = fixture(FakeRuntime::default());
    let outcome = execute(&fixture).await;
    let json = serde_json::to_string(&outcome.report).unwrap();
    assert!(json.contains("started with key"), "logs are collected");
    assert!(!json.contains(SECRET), "the secret leaked into the report");
}

#[tokio::test(start_paused = true)]
async fn a_leaky_network_blocks_before_any_workload_starts() {
    let fixture = fixture(FakeRuntime {
        leaky_network: true,
        ..FakeRuntime::default()
    });
    let outcome = execute(&fixture).await;
    assert_eq!(outcome.report.verdict, Verdict::Blocked);
    assert!(
        outcome.report.summary.contains("isolation"),
        "{}",
        outcome.report.summary
    );
    assert!(
        fixture
            .runtime
            .state()
            .created
            .iter()
            .all(|c| !c.name.contains("-svc-")),
        "a workload was created on an unverified network"
    );
    assert_nothing_left(&fixture.runtime);
    assert_production_untouched(&fixture.runtime);
}

#[tokio::test(start_paused = true)]
async fn workloads_cannot_receive_host_access() {
    let fixture = fixture(FakeRuntime::default());
    execute(&fixture).await;
    let state = fixture.runtime.state();
    let workloads: Vec<_> = state
        .created
        .iter()
        .filter(|c| c.name.contains("-svc-"))
        .collect();
    assert_eq!(workloads.len(), 4, "two services on two sides");
    for spec in workloads {
        assert!(spec.capture_sources.is_empty());
        assert!(spec.memory_bytes > 0 && spec.pids_limit > 0);
        assert!(spec.cap_drop.iter().any(|c| c == "NET_RAW"));
        assert!(
            spec.volumes
                .iter()
                .all(|v| v.volume.starts_with("lifeboat-"))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_database_directory_is_restored_not_copied() {
    let fixture = fixture(FakeRuntime::default());
    execute(&fixture).await;
    let state = fixture.runtime.state();
    assert!(
        !state
            .created
            .iter()
            .any(|c| c.volumes.iter().any(|v| v.volume == "p_pgdata")),
        "the production data directory was mounted"
    );
}

#[tokio::test(start_paused = true)]
async fn nothing_is_mounted_over_database_first_boot_scripts() {
    // Regression (found end to end): an empty volume mounted at the path of a
    // single-file init script turned it into a directory and crashed PostgreSQL.
    let fixture = fixture(FakeRuntime::default());
    let mut d = deployment();
    let db = d.services.get_mut("db").unwrap();
    for target in [
        "/docker-entrypoint-initdb.d/seed.sql",
        "/docker-entrypoint-initdb.d",
    ] {
        db.mounts.push(Mount {
            kind: MountKind::Bind("/srv/app/seed.sql".into()),
            target: target.into(),
            read_only: true,
        });
    }
    let plan = build_plan(
        fixture.runtime.as_ref(),
        d,
        lifeboat_config::parse(CONFIG).unwrap(),
        &Registry::builtin().unwrap(),
        &|_| None,
    )
    .await
    .unwrap();
    fixture
        .engine
        .execute(plan, run_id(), "{}", CancellationToken::new())
        .await
        .unwrap();
    let state = fixture.runtime.state();
    let databases: Vec<_> = state
        .created
        .iter()
        .filter(|c| c.name.ends_with("-svc-db"))
        .collect();
    assert_eq!(databases.len(), 2);
    for spec in databases {
        let targets: Vec<_> = spec.volumes.iter().map(|v| v.target.as_str()).collect();
        assert_eq!(targets, ["/var/lib/postgresql/data"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_disrupted_environment_is_never_blamed_on_the_application() {
    // Regression (found end to end by restarting the Docker daemon): stopped
    // containers were judged as application failures. On the candidate side that
    // would be a false FAIL.
    for side in ["baseline", "candidate"] {
        let fixture = fixture(FakeRuntime {
            disrupted_side: Some(side),
            ..FakeRuntime::default()
        });
        let outcome = execute(&fixture).await;
        assert_eq!(outcome.report.verdict, Verdict::Blocked, "{side}");
        assert!(
            outcome.report.summary.contains("disrupted"),
            "{side}: {}",
            outcome.report.summary
        );
        assert!(
            outcome.report.findings.iter().all(|f| !f.blocking),
            "{side}: {:?}",
            outcome.report.findings
        );
        assert_nothing_left(&fixture.runtime);
        assert_production_untouched(&fixture.runtime);
    }
}

#[tokio::test(start_paused = true)]
async fn audit_databases_that_are_not_compared_are_disclosed() {
    let fixture = fixture(FakeRuntime {
        databases: r#"["app","audit_log"]"#,
        ..FakeRuntime::default()
    });
    let outcome = execute(&fixture).await;
    assert!(
        outcome
            .report
            .coverage
            .not_verified
            .iter()
            .any(|g| g.contains("audit_log")),
        "{:?}",
        outcome.report.coverage.not_verified
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_mid_capture_cleans_up() {
    let fixture = fixture(FakeRuntime {
        hang_on_copy: true,
        ..FakeRuntime::default()
    });
    let plan = plan(&fixture, CONFIG).await;
    let cancel = CancellationToken::new();
    let trigger = {
        let cancel = cancel.clone();
        let journal = fixture.engine.journal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            // As `lifeboat runs cancel` does from another process.
            journal.request_cancel(&run_id()).unwrap();
            drop(cancel);
        })
    };
    let outcome = fixture
        .engine
        .execute(plan, run_id(), "{}", cancel)
        .await
        .unwrap();
    trigger.await.unwrap();
    assert_eq!(outcome.report.verdict, Verdict::Cancelled);
    assert_nothing_left(&fixture.runtime);
    assert_production_untouched(&fixture.runtime);
}

/// Simulates a killed process: the pipeline is dropped without concluding.
async fn crash_after(fixture: &Fixture, config: &str) {
    let plan = plan(fixture, config).await;
    let engine = fixture.engine.clone();
    let task = tokio::spawn(async move {
        engine
            .execute(plan, run_id(), "{}", CancellationToken::new())
            .await
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn a_crashed_run_is_detected_and_fully_cleaned() {
    let fixture = fixture(FakeRuntime {
        hang_on_copy: true,
        ..FakeRuntime::default()
    });
    crash_after(&fixture, CONFIG).await;
    assert!(
        !fixture.runtime.state().containers.is_empty(),
        "left behind"
    );

    assert_eq!(fixture.engine.reconcile().unwrap(), [run_id()]);
    let record = fixture.engine.journal.run(&run_id()).unwrap();
    assert_eq!(record.state, RunState::Interrupted);

    // The capture never completed, so a resume must refuse.
    let again = plan(&fixture, CONFIG).await;
    let refused = fixture
        .engine
        .resume(again, run_id(), CancellationToken::new())
        .await;
    assert!(
        matches!(refused, Err(EngineError::Blocked(_))),
        "{refused:?}"
    );

    assert!(
        fixture
            .engine
            .cleanup(&run_id())
            .await
            .unwrap()
            .is_complete()
    );
    assert_nothing_left(&fixture.runtime);
    assert_production_untouched(&fixture.runtime);
}

#[tokio::test(start_paused = true)]
async fn a_second_run_against_the_same_deployment_is_refused() {
    let fixture = fixture(FakeRuntime::default());
    let _held = fixture.engine.journal.lock_deployment("p").unwrap();
    let plan = plan(&fixture, CONFIG).await;
    let result = fixture
        .engine
        .execute(plan, run_id(), "{}", CancellationToken::new())
        .await;
    assert!(
        matches!(
            result,
            Err(EngineError::Journal(
                lifeboat_journal::JournalError::Locked { .. }
            ))
        ),
        "{result:?}"
    );
    assert!(fixture.runtime.state().created.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_engine_failure_still_cleans_up() {
    let fixture = fixture(FakeRuntime {
        fail_creates: true,
        ..FakeRuntime::default()
    });
    let outcome = execute(&fixture).await;
    assert_eq!(outcome.report.verdict, Verdict::Blocked);
    let record = fixture.engine.journal.run(&run_id()).unwrap();
    assert_eq!(record.state, RunState::Failed);
    assert_nothing_left(&fixture.runtime);
}

#[test]
fn production_fixture_names_match_the_deployment() {
    let d = deployment();
    for id in PRODUCTION_CONTAINERS {
        assert!(
            d.services
                .values()
                .any(|s| s.running.as_ref().is_some_and(|r| r.id == id))
        );
    }
}

#[test]
fn run_ids_are_valid_and_time_prefixed() {
    let id = new_run_id().unwrap();
    assert_eq!(id.as_str().len(), 21, "{id}");
}

#[tokio::test(start_paused = true)]
async fn audit_resume_refuses_a_snapshot_volume_it_did_not_create() {
    let fixture = fixture(FakeRuntime {
        hang_on_http: true,
        ..FakeRuntime::default()
    });
    crash_after(&fixture, CONFIG).await;
    fixture.engine.reconcile().unwrap();

    // The same name, but no longer the volume this run created.
    let run_dir = fixture.engine.journal.run_dir(&run_id()).unwrap();
    let captured = crate::snapshot::load(&run_dir)
        .unwrap()
        .expect("the capture completed before the crash");
    let replaced = captured.sources[0].volume.clone();
    fixture.runtime.add_volume(&replaced, Default::default());

    let again = plan(&fixture, CONFIG).await;
    // A resume that wrongly carries on would wait on the check for ever.
    let resume = fixture
        .engine
        .resume(again, run_id(), CancellationToken::new());
    let refused = tokio::time::timeout(Duration::from_secs(3600), resume)
        .await
        .expect("resume carried on instead of refusing");
    assert!(
        matches!(&refused, Err(EngineError::Blocked(m)) if m.contains("not created by this run")),
        "{refused:?}"
    );
}

fn blocked_dump() -> FakeRuntime {
    FakeRuntime {
        hang_on_dump: true,
        ..FakeRuntime::default()
    }
}

fn open_sessions(fixture: &Fixture) -> Vec<String> {
    fixture.runtime.state().sessions.clone()
}

#[tokio::test(start_paused = true)]
async fn cancelling_stops_the_export_running_in_production() {
    let fixture = fixture(blocked_dump());
    let plan = plan(&fixture, CONFIG).await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        trigger.cancel();
    });
    let outcome = fixture
        .engine
        .execute(plan, run_id(), "{}", cancel)
        .await
        .unwrap();
    assert_eq!(outcome.report.verdict, Verdict::Cancelled);
    assert_eq!(open_sessions(&fixture), Vec::<String>::new());
    assert!(outcome.cleanup.is_complete(), "{:?}", outcome.cleanup);
    assert_production_untouched(&fixture.runtime);
}

#[tokio::test(start_paused = true)]
async fn cleanup_stops_an_export_left_by_a_killed_run() {
    let fixture = fixture(blocked_dump());
    crash_after(&fixture, CONFIG).await;
    assert_eq!(open_sessions(&fixture).len(), 1, "it outlives the caller");
    fixture.engine.reconcile().unwrap();
    let report = fixture.engine.cleanup(&run_id()).await.unwrap();
    assert!(report.is_complete(), "{report:?}");
    assert_eq!(open_sessions(&fixture), Vec::<String>::new());
    assert_nothing_left(&fixture.runtime);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_cannot_be_stopped_is_reported() {
    let fixture = fixture(FakeRuntime {
        sessions_cannot_be_stopped: true,
        ..blocked_dump()
    });
    crash_after(&fixture, CONFIG).await;
    fixture.engine.reconcile().unwrap();
    let report = fixture.engine.cleanup(&run_id()).await.unwrap();
    assert!(
        report
            .failed
            .iter()
            .any(|f| f.contains("lifeboat/test-run")),
        "{report:?}"
    );
    // Resources are still removed, and a later cleanup can try again.
    assert_nothing_left(&fixture.runtime);
    let again = fixture.engine.cleanup(&run_id()).await.unwrap();
    assert!(!again.is_complete(), "{again:?}");
}

#[tokio::test(start_paused = true)]
async fn every_export_is_named_and_gives_up_on_locks() {
    let fixture = fixture(FakeRuntime::default());
    execute(&fixture).await;
    let requests = fixture.runtime.state().production_requests.clone();
    let exports: Vec<_> = requests
        .iter()
        .filter(|(command, _)| command[0].starts_with("pg_dump"))
        .collect();
    assert!(!exports.is_empty());
    for (command, env) in exports {
        assert!(
            command.iter().any(|a| a == "--lock-wait-timeout=60000"),
            "{command:?}"
        );
        assert_eq!(env, &["PGAPPNAME=lifeboat/test-run"], "{command:?}");
    }
    // A run that exported successfully asks production for nothing more.
    assert!(
        !requests
            .iter()
            .any(|(c, _)| c.iter().any(|a| a.contains("pg_terminate_backend")))
    );
}

#[tokio::test(start_paused = true)]
async fn an_export_in_a_paused_container_is_not_forgotten() {
    let fixture = fixture(FakeRuntime {
        production_paused: true,
        // A paused container accepts no commands.
        sessions_cannot_be_stopped: true,
        ..blocked_dump()
    });
    crash_after(&fixture, CONFIG).await;
    fixture.engine.reconcile().unwrap();
    let report = fixture.engine.cleanup(&run_id()).await.unwrap();
    assert!(!report.is_complete(), "{report:?}");
    let again = fixture.engine.cleanup(&run_id()).await.unwrap();
    assert!(!again.is_complete(), "the record was dropped: {again:?}");
}

#[tokio::test(start_paused = true)]
async fn a_rollback_is_not_rehearsed_unless_asked_for() {
    let fixture = fixture(FakeRuntime::default());
    let outcome = execute(&fixture).await;
    assert!(outcome.report.rollback.is_none());
    let state = fixture.runtime.state();
    assert!(
        state
            .created
            .iter()
            .all(|spec| !spec.name.contains("-rollback-")),
        "no rollback environment was created"
    );
}

#[tokio::test(start_paused = true)]
async fn previous_versions_that_work_on_the_upgraded_data_are_a_safe_rollback() {
    let fixture = fixture(FakeRuntime::default());
    let outcome = execute_with(&fixture, &with_rollback("require")).await;
    let rollback = outcome.report.rollback.as_ref().unwrap();
    assert_eq!(
        rollback.status,
        RollbackStatus::Safe,
        "{}",
        rollback.summary
    );
    assert!(rollback.required);
    assert!(rollback.observation.is_some());
    assert_eq!(outcome.report.verdict, Verdict::Pass);
    assert!(outcome.cleanup.is_complete());
    assert_nothing_left(&fixture.runtime);
    assert_production_untouched(&fixture.runtime);

    // The rollback ran the *current* image, on a network of its own.
    let state = fixture.runtime.state();
    let web = state
        .created
        .iter()
        .find(|spec| spec.name.contains("-rollback-svc-web"))
        .expect("the rollback started the web service");
    let baseline = state
        .created
        .iter()
        .find(|spec| spec.name.contains("-baseline-svc-web"))
        .unwrap();
    let candidate = state
        .created
        .iter()
        .find(|spec| spec.name.contains("-candidate-svc-web"))
        .unwrap();
    assert_eq!(web.image, baseline.image);
    assert_ne!(web.image, candidate.image);
    assert!(web.network.as_deref().unwrap().contains("rollback"));
    drop(state);

    // The upgraded data is a copy of production data: gone with the run.
    let dir = fixture.engine.journal.run_dir(&run_id()).unwrap();
    assert!(!dir.join("snapshot").exists(), "upgraded data was retained");
    let timeline: Vec<&str> = outcome
        .report
        .timeline
        .iter()
        .map(|e| e.state.as_str())
        .collect();
    assert!(timeline.contains(&"ROLLBACK_STARTING"), "{timeline:?}");
    assert!(timeline.contains(&"ROLLBACK_VERIFYING"), "{timeline:?}");
}

#[tokio::test(start_paused = true)]
async fn an_unsafe_rollback_is_reported_without_failing_the_run_by_default() {
    let fixture = fixture(FakeRuntime {
        rollback_documents: Some(40),
        ..FakeRuntime::default()
    });
    let outcome = execute_with(&fixture, &with_rollback("check")).await;
    let rollback = outcome.report.rollback.as_ref().unwrap();
    assert_eq!(rollback.status, RollbackStatus::Unsafe);
    assert!(!rollback.required);
    assert_eq!(outcome.report.verdict, Verdict::Pass, "advisory by default");
    let finding = outcome
        .report
        .findings
        .iter()
        .find(|f| f.title.starts_with("Rollback: "))
        .expect("the finding is in the main list");
    assert!(!finding.blocking);
    assert!(finding.remediation.is_some());
    assert_nothing_left(&fixture.runtime);
}

#[tokio::test(start_paused = true)]
async fn a_required_rollback_that_is_unsafe_fails_the_run() {
    let fixture = fixture(FakeRuntime {
        rollback_documents: Some(40),
        ..FakeRuntime::default()
    });
    let outcome = execute_with(&fixture, &with_rollback("require")).await;
    assert_eq!(outcome.report.verdict, Verdict::Fail);
    assert_eq!(
        outcome.report.rollback.as_ref().unwrap().status,
        RollbackStatus::Unsafe
    );
    assert!(
        outcome.report.summary.contains("Rollback"),
        "{}",
        outcome.report.summary
    );
}

#[tokio::test(start_paused = true)]
async fn an_export_that_fails_means_unverified_and_never_a_silent_pass_when_required() {
    let failing = || {
        fixture(FakeRuntime {
            fail_rollback_export: true,
            ..FakeRuntime::default()
        })
    };

    let fixture = failing();
    let outcome = execute_with(&fixture, &with_rollback("check")).await;
    let rollback = outcome.report.rollback.as_ref().unwrap();
    assert_eq!(rollback.status, RollbackStatus::Unverified);
    assert!(
        rollback.summary.contains("out of shared memory"),
        "{}",
        rollback.summary
    );
    assert_eq!(
        outcome.report.verdict,
        Verdict::Pass,
        "the upgrade result is kept"
    );
    assert_nothing_left(&fixture.runtime);

    let fixture = failing();
    let outcome = execute_with(&fixture, &with_rollback("require")).await;
    assert_eq!(outcome.report.verdict, Verdict::Inconclusive);
}

#[tokio::test(start_paused = true)]
async fn an_upgrade_that_changes_no_image_has_nothing_to_roll_back() {
    let fixture = fixture(FakeRuntime::default());
    let config = with_rollback("require").replace("web = \"example/web:2\"", "");
    let outcome = execute_with(&fixture, &config).await;
    let rollback = outcome.report.rollback.as_ref().unwrap();
    assert_eq!(rollback.status, RollbackStatus::NotApplicable);
    assert!(
        outcome
            .report
            .findings
            .iter()
            .all(|f| !f.title.starts_with("Rollback: ")),
        "nothing to roll back is not a failure"
    );
}
