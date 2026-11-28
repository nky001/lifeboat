//! Safety assessment.
//!
//! The policy decides whether a deployment can be rehearsed without risking
//! production. It is deny-by-default: configuration that grants access to the
//! host, to production storage, or that Lifeboat cannot reproduce safely is a
//! [`Severity::Blocker`], and a plan with any blocker never allocates resources.

mod rules;

pub use rules::{assess, forbidden_host_path};

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// How serious a safety issue is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Context the user should know.
    Info,
    /// Rehearsal proceeds, but with reduced fidelity or coverage.
    Warning,
    /// Rehearsal must not start.
    Blocker,
}

/// One result of the assessment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    /// Severity.
    pub severity: Severity,
    /// Stable machine-readable code, e.g. `privileged-service`.
    pub code: String,
    /// Service concerned, if any.
    pub service: Option<String>,
    /// What was found.
    pub message: String,
    /// What the user can do about it.
    pub remediation: String,
}

/// The complete assessment of a deployment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    /// Issues ordered most severe first.
    pub issues: Vec<Issue>,
}

impl Assessment {
    /// True when no blocker was found.
    pub fn is_rehearsable(&self) -> bool {
        self.blockers().next().is_none()
    }

    /// Only the blockers.
    pub fn blockers(&self) -> impl Iterator<Item = &Issue> {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Blocker)
    }

    /// Adds an issue and keeps the ordering invariant.
    pub fn push(&mut self, issue: Issue) {
        self.issues.push(issue);
        self.sort();
    }

    pub(crate) fn sort(&mut self) {
        self.issues.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then_with(|| a.service.cmp(&b.service))
                .then_with(|| a.code.cmp(&b.code))
        });
    }
}

/// What the user has explicitly decided. Every relaxation is opt-in and named;
/// there is no "allow everything" switch.
#[derive(Debug, Clone, Default)]
pub struct PolicyOptions {
    /// Services deliberately left out of the rehearsal.
    pub excluded_services: BTreeSet<String>,
    /// Mount targets, as `service:/path`, that are left empty in the rehearsal
    /// instead of being copied.
    pub skipped_mounts: BTreeSet<String>,
}
