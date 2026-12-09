use std::collections::BTreeMap;

use lifeboat_core::evidence::{DatabaseState, FileEntry, TableState};
use lifeboat_core::verdict::{Verdict, classify};

use super::*;

fn check(id: &str, status: CheckStatus) -> CheckResult {
    CheckResult {
        id: id.into(),
        category: Category::Application,
        title: id.into(),
        mandatory: true,
        status,
        detail: String::new(),
        measurements: Vec::new(),
    }
}

fn counted(id: &str, value: u64) -> CheckResult {
    CheckResult {
        measurements: vec![Measurement {
            name: "count".into(),
            value: Some(value.into()),
            rule: CompareRule::NotDecreased,
        }],
        ..check(id, CheckStatus::Passed)
    }
}

fn database(tables: &[(&str, u64)]) -> BTreeMap<String, DatabaseState> {
    let tables = tables
        .iter()
        .map(|(name, rows)| {
            (
                (*name).to_owned(),
                TableState {
                    columns: BTreeMap::new(),
                    rows: *rows,
                },
            )
        })
        .collect();
    BTreeMap::from([(
        "db".to_owned(),
        DatabaseState {
            tables,
            invalid_objects: Vec::new(),
        },
    )])
}

fn manifest(files: &[(&str, &str)]) -> BTreeMap<String, FileManifest> {
    let entries = files
        .iter()
        .map(|(path, digest)| {
            (
                (*path).to_owned(),
                FileEntry {
                    size: 1,
                    digest: (*digest).to_owned(),
                    mode: 0o644,
                    uid: 0,
                    gid: 0,
                },
            )
        })
        .collect();
    BTreeMap::from([("app:/media".to_owned(), entries)])
}

fn verdict(baseline: &Observation, candidate: &Observation, policy: &Policy) -> Verdict {
    let (findings, coverage) = compare(baseline, candidate, policy);
    classify(&findings, &coverage)
}

fn only(checks: Vec<CheckResult>) -> Observation {
    Observation {
        checks,
        ..Observation::default()
    }
}

#[test]
fn identical_healthy_environments_pass() {
    let side = only(vec![counted("http:a", 10)]);
    assert_eq!(verdict(&side, &side, &Policy::default()), Verdict::Pass);
}

#[test]
fn healthy_but_fewer_accessible_documents_fails() {
    // The motivating case: every container is healthy, 68 documents are gone.
    let before = only(vec![counted("http:documents", 12_480)]);
    let after = only(vec![counted("http:documents", 12_412)]);
    let (findings, coverage) = compare(&before, &after, &Policy::default());
    assert_eq!(classify(&findings, &coverage), Verdict::Fail);
    assert!(findings[0].evidence.contains("12480"));
    assert!(findings[0].evidence.contains("12412"));
}

#[test]
fn status_matrix_maps_to_the_documented_verdicts() {
    use CheckStatus::{Failed, Passed, Unavailable};
    for (before, after, expected) in [
        (Passed, Passed, Verdict::Pass),
        (Passed, Failed, Verdict::Fail),
        (Failed, Failed, Verdict::Inconclusive),
        (Unavailable, Failed, Verdict::Inconclusive),
        (Passed, Unavailable, Verdict::Inconclusive),
        (Failed, Passed, Verdict::Pass),
    ] {
        let got = verdict(
            &only(vec![check("c", before)]),
            &only(vec![check("c", after)]),
            &Policy::default(),
        );
        assert_eq!(got, expected, "{before:?} -> {after:?}");
    }
}

#[test]
fn a_guarded_value_without_a_baseline_can_never_pass() {
    // The current version failed the check, so there is no count to compare. The
    // candidate "passes" and may have lost any number of documents.
    let broken = CheckResult {
        measurements: vec![Measurement {
            name: "count".into(),
            value: None,
            rule: CompareRule::NotDecreased,
        }],
        ..check("http:documents", CheckStatus::Failed)
    };
    let after = only(vec![counted("http:documents", 3)]);
    let (findings, coverage) = compare(&only(vec![broken]), &after, &Policy::default());
    assert_eq!(
        classify(&findings, &coverage),
        Verdict::Inconclusive,
        "{findings:?}"
    );
}

#[test]
fn a_current_version_that_did_not_run_is_no_baseline() {
    let infrastructure = |status| CheckResult {
        category: Category::Infrastructure,
        ..check("infra:app:ready", status)
    };
    let before = only(vec![infrastructure(CheckStatus::Failed)]);
    let after = only(vec![infrastructure(CheckStatus::Passed)]);
    assert_eq!(
        verdict(&before, &after, &Policy::default()),
        Verdict::Inconclusive
    );
}

#[test]
fn a_check_that_vanished_from_the_candidate_is_not_ignored() {
    let before = only(vec![
        check("a", CheckStatus::Passed),
        check("b", CheckStatus::Passed),
    ]);
    let after = only(vec![check("a", CheckStatus::Passed)]);
    assert_eq!(
        verdict(&before, &after, &Policy::default()),
        Verdict::Inconclusive
    );
}

#[test]
fn row_loss_fails_only_for_protected_tables() {
    let ok = vec![check("a", CheckStatus::Passed)];
    let before = Observation {
        databases: database(&[("public.docs", 10), ("public.sessions", 5)]),
        ..only(ok.clone())
    };
    let sessions_cleared = Observation {
        databases: database(&[("public.docs", 10), ("public.sessions", 0)]),
        ..only(ok.clone())
    };
    let docs_lost = Observation {
        databases: database(&[("public.docs", 9), ("public.sessions", 5)]),
        ..only(ok)
    };
    let policy = Policy {
        database: DatabasePolicy {
            protected_tables: vec!["public.docs".into()],
        },
        ..Policy::default()
    };
    assert_eq!(verdict(&before, &sessions_cleared, &policy), Verdict::Pass);
    assert_eq!(verdict(&before, &docs_lost, &policy), Verdict::Fail);
}

#[test]
fn a_misspelled_protection_cannot_pass() {
    let side = Observation {
        databases: database(&[("public.docs", 1)]),
        ..only(vec![check("a", CheckStatus::Passed)])
    };
    let policy = Policy {
        database: DatabasePolicy {
            protected_tables: vec!["public.dcos".into()],
        },
        files: FilePolicy {
            protected: vec!["app:/nope".into()],
            ignored: Vec::new(),
        },
        ..Policy::default()
    };
    let (findings, coverage) = compare(&side, &side, &policy);
    assert_eq!(findings.iter().filter(|f| f.blocking).count(), 2);
    assert_eq!(classify(&findings, &coverage), Verdict::Inconclusive);
}

#[test]
fn lost_protected_file_fails_and_ignored_paths_are_silent() {
    let ok = vec![check("a", CheckStatus::Passed)];
    let before = Observation {
        files: manifest(&[("originals/1.pdf", "x"), ("cache/t", "1")]),
        ..only(ok.clone())
    };
    let policy = Policy {
        files: FilePolicy {
            protected: vec!["app:/media/originals".into()],
            ignored: vec!["app:/media/cache".into()],
        },
        ..Policy::default()
    };
    let cache_changed = Observation {
        files: manifest(&[("originals/1.pdf", "x"), ("cache/t", "2")]),
        ..only(ok.clone())
    };
    let (findings, _) = compare(&before, &cache_changed, &policy);
    assert!(findings.is_empty(), "{findings:?}");

    let lost = Observation {
        files: manifest(&[("cache/t", "1")]),
        ..only(ok)
    };
    assert_eq!(verdict(&before, &lost, &policy), Verdict::Fail);
}

#[test]
fn file_and_table_comparisons_count_towards_coverage() {
    // Regression (found rehearsing Paperless-ngx): coverage said no files were
    // evaluated although protected originals had been compared.
    let side = Observation {
        files: manifest(&[("originals/1.pdf", "x")]),
        databases: database(&[("public.docs", 3)]),
        ..only(vec![check("a", CheckStatus::Passed)])
    };
    let policy = Policy {
        database: DatabasePolicy {
            protected_tables: vec!["public.docs".into(), "public.missing".into()],
        },
        files: FilePolicy {
            protected: vec!["app:/media/originals".into()],
            ignored: Vec::new(),
        },
        ..Policy::default()
    };
    let (_, coverage) = compare(&side, &side, &policy);
    let of = |category| {
        let entry = coverage.categories.iter().find(|c| c.category == category);
        entry.map(|c| (c.evaluated, c.mandatory))
    };
    assert_eq!(
        of(Category::Files),
        Some((2, 1)),
        "one mount, one protection"
    );
    // Only the protection that matched something counts.
    assert_eq!(
        of(Category::Database),
        Some((2, 1)),
        "one database, one protection"
    );
}

#[test]
fn prefix_matching_respects_path_boundaries() {
    assert!(within("a:/m/originals/x", "a:/m/originals"));
    assert!(!within("a:/m/originals-old/x", "a:/m/originals"));
}

#[test]
fn slow_startup_is_reported_but_never_fails_a_run() {
    let mut before = only(vec![check("a", CheckStatus::Passed)]);
    before.metrics.startup_ms = Some(4_200);
    let mut after = before.clone();
    after.metrics.startup_ms = Some(18_600);
    let (findings, coverage) = compare(&before, &after, &Policy::default());
    assert_eq!(findings[0].kind, FindingKind::PerformanceChange);
    assert_eq!(classify(&findings, &coverage), Verdict::Pass);
}

#[test]
fn coverage_states_what_was_not_checked() {
    let side = only(vec![check("infra:a:ready", CheckStatus::Passed)]);
    let (_, coverage) = compare(&side, &side, &Policy::default());
    assert!(
        coverage
            .not_verified
            .iter()
            .any(|g| g.contains("no HTTP checks"))
    );
}

mod rollback {
    use super::*;

    fn healthy() -> Observation {
        only(vec![
            check("infra:web:running", CheckStatus::Passed),
            counted("http:documents", 100),
        ])
    }

    #[test]
    fn previous_versions_that_still_work_are_a_safe_rollback() {
        let assessment = assess_rollback(&healthy(), &healthy(), true);
        assert_eq!(assessment.status, RollbackStatus::Safe);
        assert!(assessment.findings.is_empty());
        assert!(assessment.summary.contains("2 mandatory checks"));
    }

    #[test]
    fn a_service_that_cannot_run_on_the_upgraded_data_makes_it_unsafe() {
        let rolled_back = only(vec![
            check("infra:web:running", CheckStatus::Failed),
            counted("http:documents", 100),
        ]);
        let assessment = assess_rollback(&healthy(), &rolled_back, true);
        assert_eq!(assessment.status, RollbackStatus::Unsafe);
        let finding = &assessment.findings[0];
        assert!(finding.title.starts_with("Rollback: "));
        assert!(finding.blocking, "required rollbacks block");
        assert!(finding.remediation.is_some());
    }

    #[test]
    fn without_the_requirement_an_unsafe_rollback_never_blocks() {
        let rolled_back = only(vec![check("infra:web:running", CheckStatus::Failed)]);
        let assessment = assess_rollback(&healthy(), &rolled_back, false);
        assert_eq!(assessment.status, RollbackStatus::Unsafe);
        assert!(assessment.findings.iter().all(|f| !f.blocking));
        let coverage =
            Coverage::from_statuses([(Category::Infrastructure, CheckStatus::Passed, true)]);
        assert_eq!(classify(&assessment.findings, &coverage), Verdict::Pass);
    }

    #[test]
    fn rows_lost_by_the_rollback_are_unsafe() {
        let rolled_back = only(vec![
            check("infra:web:running", CheckStatus::Passed),
            counted("http:documents", 40),
        ]);
        let assessment = assess_rollback(&healthy(), &rolled_back, false);
        assert_eq!(assessment.status, RollbackStatus::Unsafe);
        assert!(assessment.findings[0].evidence.contains("rollback 40"));
    }

    #[test]
    fn more_rows_than_before_are_fine_because_the_upgrade_may_have_added_them() {
        let rolled_back = only(vec![
            check("infra:web:running", CheckStatus::Passed),
            counted("http:documents", 130),
        ]);
        assert_eq!(
            assess_rollback(&healthy(), &rolled_back, true).status,
            RollbackStatus::Safe
        );
    }

    #[test]
    fn failures_the_baseline_had_too_are_not_blamed_on_the_rollback() {
        let baseline = only(vec![
            check("infra:web:running", CheckStatus::Passed),
            check("http:legacy", CheckStatus::Failed),
        ]);
        let rolled_back = only(vec![
            check("infra:web:running", CheckStatus::Passed),
            check("http:legacy", CheckStatus::Failed),
        ]);
        let assessment = assess_rollback(&baseline, &rolled_back, true);
        assert_eq!(assessment.status, RollbackStatus::Safe);
    }

    #[test]
    fn a_check_that_could_not_run_is_unverified_not_safe() {
        let rolled_back = only(vec![
            check("infra:web:running", CheckStatus::Passed),
            check("http:documents", CheckStatus::Unavailable),
        ]);
        let assessment = assess_rollback(&healthy(), &rolled_back, true);
        assert_eq!(assessment.status, RollbackStatus::Unverified);
        assert!(assessment.findings.iter().all(|f| f.blocking));
    }

    #[test]
    fn no_evidence_is_never_a_safe_rollback() {
        let assessment = assess_rollback(&healthy(), &only(Vec::new()), true);
        assert_ne!(assessment.status, RollbackStatus::Safe);
    }
}

proptest::proptest! {
    #[test]
    fn comparing_a_healthy_state_with_itself_never_fails(
        rows in proptest::collection::btree_map("[a-z]{1,6}", 0u64..1000, 0..12),
        count in 0u64..100_000,
    ) {
        let tables: Vec<(&str, u64)> = rows.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let side = Observation {
            databases: database(&tables),
            ..only(vec![counted("http:a", count)])
        };
        proptest::prop_assert_eq!(verdict(&side, &side, &Policy::default()), Verdict::Pass);
    }

    #[test]
    fn any_drop_in_a_guarded_count_fails(before in 1u64..100_000, lost in 1u64..100_000) {
        let after = before.saturating_sub(lost);
        let got = verdict(
            &only(vec![counted("http:a", before)]),
            &only(vec![counted("http:a", after)]),
            &Policy::default(),
        );
        proptest::prop_assert_eq!(got, Verdict::Fail);
    }
}
