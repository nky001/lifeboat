//! Golden and compatibility tests.
//!
//! The input is the stored report of a real rehearsal that upgraded
//! Paperless-ngx 2.18.4 straight to 3.5.1 on synthetic documents. Two contracts
//! follow:
//!
//! 1. Every later build must still read report format 1.x.
//! 2. Rendered output changes only deliberately. After a deliberate change, run
//!    with `UPDATE_GOLDEN=1` and review the diff.

// Test code: a panic is the failure report.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use lifeboat_core::report::RunReport;
use lifeboat_core::verdict::Verdict;
use lifeboat_report::{Style, render_html, render_junit, render_terminal};

const REAL_REPORT: &str = include_str!("data/report-v1.0.json");

fn report() -> RunReport {
    serde_json::from_str(REAL_REPORT).expect("a 1.0 report must stay readable")
}

fn assert_golden(name: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).expect("golden file is writable");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    assert!(
        expected.replace("\r\n", "\n") == actual,
        "{name} changed; run with UPDATE_GOLDEN=1 and review the diff"
    );
}

#[test]
fn a_stored_report_keeps_its_meaning() {
    let report = report();
    assert_eq!(report.schema_version, "1.0");
    assert_eq!(report.verdict, Verdict::Fail);
    assert_eq!(report.verdict.exit_code(), 1);
    assert!(report.findings.iter().any(|f| f.blocking));
}

#[test]
fn terminal_output_matches_the_golden_file() {
    assert_golden("terminal.txt", &render_terminal(&report(), Style::Plain));
}

#[test]
fn junit_output_matches_the_golden_file() {
    assert_golden("junit.xml", &render_junit(&report()));
}

#[test]
fn html_of_a_real_report_is_complete_and_offline() {
    let html = render_html(&report());
    assert!(
        html.contains("paperless.E002"),
        "the cause is in the report"
    );
    for forbidden in ["<script", "src=\"http", "href=\"http", "@import", "<link"] {
        assert!(!html.contains(forbidden), "{forbidden}");
    }
}
