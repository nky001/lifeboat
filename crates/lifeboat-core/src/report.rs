//! The result document.
//!
//! [`RunReport`] is the machine-readable contract. Every renderer derives from
//! it, and it never contains a credential: environment values are not part of
//! the model, and all free text is redacted before it is stored.

use serde::{Deserialize, Serialize};

use crate::evidence::Observation;
use crate::policy::Issue;
use crate::verdict::{Coverage, Finding, Verdict};

/// Version of the JSON report format. The major number changes only when a
/// consumer could break; 1.1 added `rollback`, 1.2 added `upgrade`.
pub const REPORT_SCHEMA_VERSION: &str = "1.2";

/// Whether the previous versions can be put back after the upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RollbackStatus {
    /// The previous versions started on the upgraded data and passed every check
    /// they passed before.
    Safe,
    /// The previous versions did not work on the upgraded data.
    Unsafe,
    /// The rehearsal could not reach a conclusion.
    Unverified,
    /// There was nothing to roll back, or no way to test it.
    NotApplicable,
}

impl RollbackStatus {
    /// Stable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Unsafe => "unsafe",
            Self::Unverified => "unverified",
            Self::NotApplicable => "not-applicable",
        }
    }
}

/// The outcome of starting the previous versions on the data the upgrade
/// produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RollbackReport {
    /// Conclusion.
    pub status: RollbackStatus,
    /// One-paragraph explanation.
    pub summary: String,
    /// Whether an unsafe rollback fails the run (`rollback = "require"`).
    pub required: bool,
    /// Evidence from the previous versions on the upgraded data.
    pub observation: Option<Observation>,
}

/// A database upgrade rehearsed by export and restore.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeReport {
    /// The upgraded service.
    pub service: String,
    /// Image production runs.
    pub from: String,
    /// Image it moves to.
    pub to: String,
    /// Databases moved.
    pub databases: u64,
    /// Tables and rows found in them after the move.
    pub tables: u64,
    /// Rows in those tables.
    pub rows: u64,
    /// Time to export, measured on production while it was running.
    pub export_ms: u64,
    /// Time to restore, measured on the copy under rehearsal resource limits.
    pub restore_ms: Option<u64>,
    /// Time for the application to become ready, measured on the copy.
    pub start_ms: Option<u64>,
    /// Whether the upgrade script was written. Only a passing run writes one.
    pub script_written: bool,
}

/// The images of one rehearsed service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceVersions {
    /// Service name.
    pub service: String,
    /// Current image reference.
    pub current: String,
    /// Content-addressed ID of the current image.
    pub current_id: String,
    /// Candidate image reference.
    pub candidate: String,
    /// Content-addressed ID of the candidate image.
    pub candidate_id: String,
}

impl ServiceVersions {
    /// True when the upgrade replaces this service's image.
    pub fn changed(&self) -> bool {
        self.current_id != self.candidate_id
    }
}

/// How trustworthy the captured baseline is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsistencyReport {
    /// Classification name.
    pub classification: String,
    /// Why.
    pub reasons: Vec<String>,
}

/// Where the rehearsal ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentInfo {
    /// Engine version.
    pub engine_version: String,
    /// Engine architecture.
    pub architecture: String,
    /// `sequential` or `parallel`.
    pub strategy: String,
}

/// One entry of the execution timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    /// RFC 3339 time.
    pub at: String,
    /// Run state.
    pub state: String,
    /// Detail.
    pub detail: String,
}

/// The complete result of one run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    /// [`REPORT_SCHEMA_VERSION`].
    pub schema_version: String,
    /// Producing version.
    pub lifeboat_version: String,
    /// Run ID.
    pub run_id: String,
    /// Compose project.
    pub project: String,
    /// RFC 3339 start.
    pub started_at: String,
    /// RFC 3339 end.
    pub finished_at: String,
    /// Classification.
    pub verdict: Verdict,
    /// One-paragraph explanation of the verdict.
    pub summary: String,
    /// Versions compared.
    pub services: Vec<ServiceVersions>,
    /// Services left out by configuration.
    pub excluded_services: Vec<String>,
    /// Applied adapters, as `id (service, maturity)`.
    pub adapters: Vec<String>,
    /// Execution environment.
    pub environment: EnvironmentInfo,
    /// Baseline consistency.
    pub consistency: ConsistencyReport,
    /// Preflight issues.
    pub preflight: Vec<Issue>,
    /// Isolation properties that were verified before any workload started.
    pub isolation: Vec<String>,
    /// What was and was not verified.
    pub coverage: Coverage,
    /// Conclusions.
    pub findings: Vec<Finding>,
    /// Evidence from the current version.
    pub baseline: Option<Observation>,
    /// Evidence from the proposed version.
    pub candidate: Option<Observation>,
    /// Whether going back is possible. Absent unless a rollback was rehearsed.
    #[serde(default)]
    pub rollback: Option<RollbackReport>,
    /// The database upgrade, for `lifeboat upgrade` runs.
    #[serde(default)]
    pub upgrade: Option<UpgradeReport>,
    /// Every operation performed against production resources.
    pub production_access: Vec<String>,
    /// Timeline.
    pub timeline: Vec<TimelineEntry>,
}
