//! Findings and the final classification.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::evidence::{Category, CheckStatus};

/// What a finding means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    /// Data or files were lost or damaged.
    IntegrityViolation,
    /// Worked before the upgrade, fails after it.
    Regression,
    /// Already failing before the upgrade.
    PreExisting,
    /// A required observation is missing or unstable.
    Unverifiable,
    /// Slower or larger; informational because samples are uncontrolled.
    PerformanceChange,
    /// A change worth reviewing that is not by itself an error.
    ChangeForReview,
    /// A change the adapter or configuration says to expect.
    ExpectedChange,
    /// A requirement documented by the vendor. Advisory: it is not something the
    /// rehearsal observed.
    DocumentedRequirement,
}

impl FindingKind {
    /// Human-readable name.
    pub const fn title(self) -> &'static str {
        match self {
            Self::IntegrityViolation => "Integrity violation",
            Self::Regression => "Regression",
            Self::PreExisting => "Pre-existing failure",
            Self::Unverifiable => "Unverifiable",
            Self::PerformanceChange => "Performance change",
            Self::ChangeForReview => "Change to review",
            Self::ExpectedChange => "Expected change",
            Self::DocumentedRequirement => "Documented requirement",
        }
    }
}

/// One conclusion drawn from the evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Meaning.
    pub kind: FindingKind,
    /// Layer.
    pub category: Category,
    /// Whether it affects the verdict.
    pub blocking: bool,
    /// One-line summary.
    pub title: String,
    /// Evidence, already redacted.
    pub evidence: String,
    /// Suggested next step.
    pub remediation: Option<String>,
}

/// Final result of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Verdict {
    /// All mandatory checks passed within the stated coverage.
    Pass,
    /// A mandatory check detected a real compatibility or integrity problem.
    Fail,
    /// The evidence does not support a conclusion.
    Inconclusive,
    /// The rehearsal could not safely begin or continue.
    Blocked,
    /// The user interrupted the run.
    Cancelled,
}

impl Verdict {
    /// Stable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Inconclusive => "INCONCLUSIVE",
            Self::Blocked => "BLOCKED",
            Self::Cancelled => "CANCELLED",
        }
    }

    /// Documented process exit code.
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::Fail => 1,
            Self::Inconclusive => 2,
            Self::Blocked => 3,
            Self::Cancelled => 4,
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How much of one layer was actually verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryCoverage {
    /// Layer.
    pub category: Category,
    /// Checks that reached a pass or fail in the candidate.
    pub evaluated: usize,
    /// Checks without a conclusion.
    pub unavailable: usize,
    /// Of the evaluated checks, how many are mandatory.
    pub mandatory: usize,
}

/// What was and was not verified.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    /// Per-layer counts.
    pub categories: Vec<CategoryCoverage>,
    /// Things that were not checked, in plain language.
    pub not_verified: Vec<String>,
}

impl Coverage {
    /// Tallies candidate check results.
    pub fn from_statuses(
        statuses: impl IntoIterator<Item = (Category, CheckStatus, bool)>,
    ) -> Self {
        let mut categories: Vec<CategoryCoverage> = Category::ALL
            .iter()
            .map(|&category| CategoryCoverage {
                category,
                evaluated: 0,
                unavailable: 0,
                mandatory: 0,
            })
            .collect();
        for (category, status, mandatory) in statuses {
            for entry in categories.iter_mut().filter(|c| c.category == category) {
                if status == CheckStatus::Unavailable {
                    entry.unavailable += 1;
                } else {
                    entry.evaluated += 1;
                    entry.mandatory += usize::from(mandatory);
                }
            }
        }
        Self {
            categories,
            not_verified: Vec::new(),
        }
    }

    /// Number of mandatory checks that reached a conclusion.
    pub fn mandatory_evaluated(&self) -> usize {
        self.categories.iter().map(|c| c.mandatory).sum()
    }
}

/// Derives the verdict of a completed comparison.
///
/// Observed damage wins over missing evidence: a proven regression is a `FAIL`
/// even if other checks could not run. Without proven damage, any blocking
/// uncertainty, or no mandatory evidence at all, is `INCONCLUSIVE`.
pub fn classify(findings: &[Finding], coverage: &Coverage) -> Verdict {
    let blocking = |kinds: &[FindingKind]| {
        findings
            .iter()
            .any(|f| f.blocking && kinds.contains(&f.kind))
    };
    if blocking(&[FindingKind::IntegrityViolation, FindingKind::Regression]) {
        Verdict::Fail
    } else if findings.iter().any(|f| f.blocking) || coverage.mandatory_evaluated() == 0 {
        Verdict::Inconclusive
    } else {
        Verdict::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(kind: FindingKind, blocking: bool) -> Finding {
        Finding {
            kind,
            category: Category::Application,
            blocking,
            title: String::new(),
            evidence: String::new(),
            remediation: None,
        }
    }

    fn covered() -> Coverage {
        Coverage::from_statuses([(Category::Infrastructure, CheckStatus::Passed, true)])
    }

    #[test]
    fn no_evidence_is_never_a_pass() {
        assert_eq!(classify(&[], &Coverage::default()), Verdict::Inconclusive);
        let only_unavailable =
            Coverage::from_statuses([(Category::Database, CheckStatus::Unavailable, true)]);
        assert_eq!(classify(&[], &only_unavailable), Verdict::Inconclusive);
    }

    #[test]
    fn proven_damage_outranks_missing_evidence() {
        let findings = [
            finding(FindingKind::Unverifiable, true),
            finding(FindingKind::Regression, true),
        ];
        assert_eq!(classify(&findings, &covered()), Verdict::Fail);
    }

    #[test]
    fn broken_baseline_is_inconclusive_not_fail() {
        let findings = [finding(FindingKind::PreExisting, true)];
        assert_eq!(classify(&findings, &covered()), Verdict::Inconclusive);
    }

    #[test]
    fn advisory_findings_do_not_change_a_pass() {
        let findings = [
            finding(FindingKind::PerformanceChange, false),
            finding(FindingKind::ChangeForReview, false),
            finding(FindingKind::Regression, false),
        ];
        assert_eq!(classify(&findings, &covered()), Verdict::Pass);
    }

    #[test]
    fn exit_codes_are_stable_and_distinct() {
        let codes = [
            Verdict::Pass,
            Verdict::Fail,
            Verdict::Inconclusive,
            Verdict::Blocked,
            Verdict::Cancelled,
        ]
        .map(Verdict::exit_code);
        assert_eq!(codes, [0, 1, 2, 3, 4]);
    }
}
