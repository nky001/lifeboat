//! Typed observations collected from one rehearsal environment.
//!
//! A check that could not be evaluated is [`CheckStatus::Unavailable`]; it is
//! never collapsed into a pass or a failure.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Which environment an observation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// Current versions against the captured state.
    Baseline,
    /// Proposed versions against the same captured state.
    Candidate,
    /// Current versions again, on the data the proposed versions produced: what
    /// a rollback would find.
    Rollback,
}

impl Side {
    /// Short stable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Candidate => "candidate",
            Self::Rollback => "rollback",
        }
    }
}

/// Layer of verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    /// Containers, readiness, logs.
    Infrastructure,
    /// Schema, rows, queries.
    Database,
    /// HTTP behaviour.
    Application,
    /// Files in persistent storage.
    Files,
}

impl Category {
    /// Every category, in report order.
    pub const ALL: [Category; 4] = [
        Self::Infrastructure,
        Self::Database,
        Self::Application,
        Self::Files,
    ];

    /// Human-readable name.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Infrastructure => "Infrastructure",
            Self::Database => "Database",
            Self::Application => "Application",
            Self::Files => "Files",
        }
    }
}

/// Outcome of one check in one environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// The expectation held.
    Passed,
    /// The expectation did not hold.
    Failed,
    /// No conclusion could be drawn.
    Unavailable,
}

/// How a value observed by a check should compare between environments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareRule {
    /// The candidate value must equal the baseline value.
    Equal,
    /// A numeric value must not be smaller in the candidate.
    NotDecreased,
    /// A numeric value must not be larger in the candidate.
    NotIncreased,
}

/// A value extracted by a check, compared across environments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    /// Name, unique within its check.
    pub name: String,
    /// Observed value; `None` when it could not be extracted.
    pub value: Option<serde_json::Value>,
    /// Comparison rule.
    pub rule: CompareRule,
}

/// One executed check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckResult {
    /// Stable identifier, equal across environments, e.g. `http:documents`.
    pub id: String,
    /// Layer.
    pub category: Category,
    /// Short description.
    pub title: String,
    /// Whether a failure or missing result affects the verdict.
    pub mandatory: bool,
    /// Outcome.
    pub status: CheckStatus,
    /// Explanation, already redacted.
    pub detail: String,
    /// Values to compare between environments.
    #[serde(default)]
    pub measurements: Vec<Measurement>,
}

/// One table of a captured database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableState {
    /// `column name -> data type`.
    pub columns: BTreeMap<String, String>,
    /// Exact row count.
    pub rows: u64,
}

/// Schema and row counts of one database.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseState {
    /// Tables keyed by `schema.table`.
    pub tables: BTreeMap<String, TableState>,
    /// Invalid indexes and unvalidated constraints.
    pub invalid_objects: Vec<String>,
}

/// One file in persistent storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Size in bytes (zero for links).
    pub size: u64,
    /// BLAKE3 of the content, or `link:<target>` for symbolic links.
    pub digest: String,
    /// POSIX mode bits.
    pub mode: u32,
    /// Owner user ID.
    pub uid: u64,
    /// Owner group ID.
    pub gid: u64,
}

/// Files of one persistent mount keyed by relative path.
pub type FileManifest = BTreeMap<String, FileEntry>;

/// Resource and timing measurements. Single samples from a shared host: they
/// inform the reader but never fail a run on their own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metrics {
    /// Time from first container start until every service was ready.
    pub startup_ms: Option<u64>,
    /// Memory in use per service after verification.
    pub memory_bytes: BTreeMap<String, u64>,
    /// Median response time per HTTP check ID.
    pub latency_ms: BTreeMap<String, u64>,
}

/// Everything observed in one environment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    /// Executed checks.
    pub checks: Vec<CheckResult>,
    /// Database state keyed by service name.
    pub databases: BTreeMap<String, DatabaseState>,
    /// File manifests keyed by `service:/mount/target`, after verification.
    pub files: BTreeMap<String, FileManifest>,
    /// Measurements.
    pub metrics: Metrics,
    /// Redacted log tails keyed by service name.
    pub logs: BTreeMap<String, String>,
}

impl Observation {
    /// Looks a check up by ID.
    pub fn check(&self, id: &str) -> Option<&CheckResult> {
        self.checks.iter().find(|c| c.id == id)
    }
}
