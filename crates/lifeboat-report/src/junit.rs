//! JUnit XML, for CI systems.
//!
//! Each blocking finding becomes a failing (or erroring) test case, and each
//! candidate check a test case. An extra `verdict` case guarantees that a run
//! which is not a PASS can never appear green, even with no other failures.

use std::fmt::{Result, Write};

use lifeboat_core::evidence::CheckStatus;
use lifeboat_core::report::RunReport;
use lifeboat_core::verdict::{FindingKind, Verdict};

use crate::text::{escape, one_line};

enum Outcome {
    Passed,
    Failed(String),
    Errored(String),
    Skipped(String),
}

struct Case {
    class: String,
    name: String,
    outcome: Outcome,
}

/// Renders the JUnit document.
pub fn render_junit(report: &RunReport) -> String {
    let mut cases = vec![Case {
        class: "lifeboat".into(),
        name: "verdict".into(),
        outcome: match report.verdict {
            Verdict::Pass => Outcome::Passed,
            Verdict::Fail => Outcome::Failed(report.summary.clone()),
            _ => Outcome::Errored(format!("{}: {}", report.verdict, report.summary)),
        },
    }];
    for check in report.candidate.iter().flat_map(|c| &c.checks) {
        cases.push(Case {
            class: format!("lifeboat.checks.{}", check.category.title()),
            name: check.id.clone(),
            outcome: match check.status {
                CheckStatus::Passed => Outcome::Passed,
                CheckStatus::Failed if check.mandatory => Outcome::Failed(check.detail.clone()),
                // Optional failures must not break a build that passed.
                CheckStatus::Failed => Outcome::Skipped(format!("optional: {}", check.detail)),
                CheckStatus::Unavailable => Outcome::Skipped(check.detail.clone()),
            },
        });
    }
    for finding in report.findings.iter().filter(|f| f.blocking) {
        let message = finding.evidence.clone();
        cases.push(Case {
            class: format!("lifeboat.findings.{}", finding.category.title()),
            name: finding.title.clone(),
            outcome: match finding.kind {
                FindingKind::Regression | FindingKind::IntegrityViolation => {
                    Outcome::Failed(message)
                }
                _ => Outcome::Errored(message),
            },
        });
    }
    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = write_document(&mut out, report, &cases);
    out
}

fn write_document(w: &mut String, report: &RunReport, cases: &[Case]) -> Result {
    let count = |wanted: fn(&Outcome) -> bool| cases.iter().filter(|c| wanted(&c.outcome)).count();
    writeln!(w, r#"<?xml version="1.0" encoding="UTF-8"?>"#)?;
    writeln!(
        w,
        r#"<testsuite name="lifeboat:{}" tests="{}" failures="{}" errors="{}" skipped="{}" timestamp="{}">"#,
        escape(&one_line(&report.project)),
        cases.len(),
        count(|o| matches!(o, Outcome::Failed(_))),
        count(|o| matches!(o, Outcome::Errored(_))),
        count(|o| matches!(o, Outcome::Skipped(_))),
        escape(&report.started_at),
    )?;
    for case in cases {
        write!(
            w,
            r#"  <testcase classname="{}" name="{}">"#,
            escape(&case.class),
            escape(&one_line(&case.name))
        )?;
        match &case.outcome {
            Outcome::Passed => {}
            Outcome::Failed(m) => write!(w, r#"<failure message="{}"/>"#, escape(&one_line(m)))?,
            Outcome::Errored(m) => write!(w, r#"<error message="{}"/>"#, escape(&one_line(m)))?,
            Outcome::Skipped(m) => write!(w, r#"<skipped message="{}"/>"#, escape(&one_line(m)))?,
        }
        w.write_str("</testcase>\n")?;
    }
    w.write_str("</testsuite>\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::hostile_report;

    #[test]
    fn output_is_escaped_and_counts_agree() {
        let xml = render_junit(&hostile_report());
        assert!(!xml.contains("<script"));
        assert_eq!(xml.matches("<testsuite ").count(), 1);
        assert_eq!(xml.matches("</testsuite>").count(), 1);
        assert!(
            xml.contains(r#"tests="3" failures="3" errors="0""#),
            "{xml}"
        );
    }

    #[test]
    fn a_run_that_is_not_a_pass_is_never_green() {
        for verdict in [Verdict::Inconclusive, Verdict::Blocked, Verdict::Cancelled] {
            let mut report = hostile_report();
            report.verdict = verdict;
            report.findings.clear();
            report.candidate = None;
            assert!(render_junit(&report).contains(r#"errors="1""#), "{verdict}");
        }
    }
}
