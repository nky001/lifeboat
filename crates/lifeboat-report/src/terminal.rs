//! The terminal summary.

use std::fmt::Write as _;

use lifeboat_core::policy::Severity;
use lifeboat_core::report::{RollbackStatus, RunReport};
use lifeboat_core::verdict::Verdict;

use crate::text::{duration, one_line};

/// How to decorate terminal output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// No escape sequences.
    Plain,
    /// ANSI colour.
    Color,
}

impl Style {
    fn paint(self, code: &str, text: &str) -> String {
        match self {
            Self::Plain => text.to_owned(),
            Self::Color => format!("\x1b[{code}m{text}\x1b[0m"),
        }
    }
}

/// Longest evidence line shown; the HTML and JSON reports have the rest.
const EVIDENCE_WIDTH: usize = 400;
const MAX_ADVISORY_FINDINGS: usize = 8;

fn shorten(text: &str) -> String {
    let line = one_line(text);
    if line.chars().count() <= EVIDENCE_WIDTH {
        line
    } else {
        let mut cut: String = line.chars().take(EVIDENCE_WIDTH).collect();
        cut.push('…');
        cut
    }
}

/// Renders the summary a person reads after a run. The verdict is always spelled
/// out, so colour is never the only signal.
pub fn render_terminal(report: &RunReport, style: Style) -> String {
    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = write_summary(&mut out, report, style);
    out
}

fn write_summary(out: &mut String, report: &RunReport, style: Style) -> std::fmt::Result {
    let color = match report.verdict {
        Verdict::Pass => "1;32",
        Verdict::Fail => "1;31",
        Verdict::Inconclusive | Verdict::Blocked => "1;33",
        Verdict::Cancelled => "1",
    };
    writeln!(
        out,
        "\n{}  run {}  project {}",
        style.paint(color, report.verdict.as_str()),
        report.run_id,
        one_line(&report.project)
    )?;
    writeln!(out, "{}", shorten(&report.summary))?;

    let changed: Vec<_> = report.services.iter().filter(|s| s.changed()).collect();
    if !changed.is_empty() {
        writeln!(out, "\nUpgrade")?;
        for s in changed {
            writeln!(
                out,
                "  {}: {} -> {}",
                one_line(&s.service),
                one_line(&s.current),
                one_line(&s.candidate)
            )?;
        }
    }

    if let Some(upgrade) = &report.upgrade {
        writeln!(out, "\nDatabase moved by export and restore")?;
        writeln!(
            out,
            "  {} database(s), {} table(s), {} row(s) after the move",
            upgrade.databases, upgrade.tables, upgrade.rows
        )?;
        let measured = |ms: Option<u64>| ms.map_or_else(|| "not reached".into(), duration);
        writeln!(
            out,
            "  export {} on production · restore {} and start {} on the copy",
            duration(upgrade.export_ms),
            measured(upgrade.restore_ms),
            measured(upgrade.start_ms)
        )?;
        if !upgrade.script_written {
            writeln!(
                out,
                "  No upgrade script: only a passing rehearsal writes one."
            )?;
        }
    }

    if let Some(rollback) = &report.rollback {
        let (color, label) = match rollback.status {
            RollbackStatus::Safe => ("1;32", "SAFE"),
            RollbackStatus::Unsafe => ("1;31", "UNSAFE"),
            RollbackStatus::Unverified => ("1;33", "UNVERIFIED"),
            RollbackStatus::NotApplicable => ("1", "NOT APPLICABLE"),
        };
        writeln!(
            out,
            "\nRollback  {}{}",
            style.paint(color, label),
            if rollback.required {
                "  (required)"
            } else {
                ""
            }
        )?;
        writeln!(out, "  {}", shorten(&rollback.summary))?;
    }

    let (blocking, other): (Vec<_>, Vec<_>) = report.findings.iter().partition(|f| f.blocking);
    if !blocking.is_empty() {
        writeln!(out, "\nBlocking findings")?;
        for finding in &blocking {
            writeln!(
                out,
                "  [{}] {}\n      {}",
                finding.kind.title(),
                one_line(&finding.title),
                shorten(&finding.evidence)
            )?;
        }
    }
    if !other.is_empty() {
        writeln!(out, "\nFor review (does not affect the verdict)")?;
        for finding in other.iter().take(MAX_ADVISORY_FINDINGS) {
            writeln!(
                out,
                "  [{}] {}\n      {}",
                finding.kind.title(),
                one_line(&finding.title),
                shorten(&finding.evidence)
            )?;
        }
        if other.len() > MAX_ADVISORY_FINDINGS {
            writeln!(
                out,
                "  … {} more in the full report",
                other.len() - MAX_ADVISORY_FINDINGS
            )?;
        }
    }
    for issue in report
        .preflight
        .iter()
        .filter(|i| i.severity == Severity::Blocker)
    {
        writeln!(
            out,
            "\nBlocker {}: {}\n  next: {}",
            issue.code,
            shorten(&issue.message),
            one_line(&issue.remediation)
        )?;
    }

    if !report.coverage.categories.is_empty() {
        writeln!(out, "\nVerification coverage (candidate)")?;
        for c in &report.coverage.categories {
            writeln!(
                out,
                "  {:<15} {:>3} evaluated ({} mandatory), {} unavailable",
                c.category.title(),
                c.evaluated,
                c.mandatory,
                c.unavailable
            )?;
        }
    }
    if !report.coverage.not_verified.is_empty() {
        writeln!(out, "\nNot verified")?;
        for gap in &report.coverage.not_verified {
            writeln!(out, "  - {}", shorten(gap))?;
        }
    }
    writeln!(
        out,
        "\nSnapshot consistency: {}",
        one_line(&report.consistency.classification)
    )?;
    writeln!(
        out,
        "Production: only read. Nothing was stopped, upgraded or reconfigured."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::hostile_report;

    #[test]
    fn plain_output_contains_no_escape_sequences_from_any_source() {
        let text = render_terminal(&hostile_report(), Style::Plain);
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(text.contains("FAIL"));
        assert!(text.contains("Not verified"));
    }

    #[test]
    fn the_rollback_verdict_is_spelled_out() {
        let text = render_terminal(&hostile_report(), Style::Plain);
        assert!(text.contains("Rollback  UNSAFE  (required)"), "{text}");
        assert!(
            text.contains("2 database(s), 3 table(s), 500 row(s)"),
            "{text}"
        );
        assert!(
            text.contains("restore 1 min 5 s and start not reached"),
            "{text}"
        );
        let colored = render_terminal(&hostile_report(), Style::Color);
        assert!(
            colored.contains("UNSAFE"),
            "colour is never the only signal"
        );
    }
}
