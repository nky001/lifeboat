use lifeboat_core::evidence::{Category, CheckResult, CheckStatus, Observation};
use lifeboat_core::report::{RollbackReport, RollbackStatus, RunReport, UpgradeReport};
use lifeboat_core::verdict::{Finding, FindingKind, Verdict};

/// Injection attempts for every output format.
pub(crate) const HOSTILE: &str =
    "<script>alert(1)</script>\"'&]]><!--\u{1b}[2J\u{0}\u{202e}</testsuite>";

pub(crate) fn hostile_report() -> RunReport {
    let observation = Observation {
        checks: vec![CheckResult {
            id: format!("http:{HOSTILE}"),
            category: Category::Application,
            title: HOSTILE.into(),
            mandatory: true,
            status: CheckStatus::Failed,
            detail: HOSTILE.into(),
            measurements: Vec::new(),
        }],
        logs: [(HOSTILE.to_owned(), HOSTILE.to_owned())].into(),
        ..Observation::default()
    };
    RunReport {
        schema_version: "1.0".into(),
        lifeboat_version: "0.1.0".into(),
        run_id: "20260101000000-abcdef".into(),
        project: HOSTILE.into(),
        started_at: "2026-01-01T00:00:00Z".into(),
        finished_at: "2026-01-01T00:01:00Z".into(),
        verdict: Verdict::Fail,
        summary: HOSTILE.into(),
        services: Vec::new(),
        excluded_services: vec![HOSTILE.into()],
        adapters: Vec::new(),
        environment: Default::default(),
        consistency: Default::default(),
        preflight: Vec::new(),
        isolation: vec![HOSTILE.into()],
        coverage: lifeboat_core::verdict::Coverage {
            categories: Vec::new(),
            not_verified: vec![HOSTILE.into()],
        },
        findings: vec![Finding {
            kind: FindingKind::Regression,
            category: Category::Application,
            blocking: true,
            title: HOSTILE.into(),
            evidence: HOSTILE.into(),
            remediation: Some(HOSTILE.into()),
        }],
        baseline: Some(observation.clone()),
        candidate: Some(observation.clone()),
        rollback: Some(RollbackReport {
            status: RollbackStatus::Unsafe,
            summary: HOSTILE.into(),
            required: true,
            observation: Some(observation),
        }),
        upgrade: Some(UpgradeReport {
            service: HOSTILE.into(),
            from: HOSTILE.into(),
            to: HOSTILE.into(),
            databases: 2,
            tables: 3,
            rows: 500,
            export_ms: 2_000,
            restore_ms: Some(65_000),
            start_ms: None,
            script_written: false,
        }),
        production_access: vec![HOSTILE.into()],
        timeline: Vec::new(),
    }
}
