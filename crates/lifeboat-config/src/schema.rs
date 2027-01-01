//! The configuration schema.

use std::collections::{BTreeMap, BTreeSet};

use lifeboat_core::checks::{DatabasePolicy, FilePolicy, HttpCheck, SqlCheck};
use lifeboat_core::deployment::ServiceRole;
use serde::{Deserialize, Serialize};

/// The whole file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// Schema version; must be present in a file.
    pub version: u32,
    /// Which deployment.
    pub deployment: DeploymentConfig,
    /// What to upgrade.
    pub candidate: CandidateConfig,
    /// Rehearsal behaviour.
    pub rehearsal: RehearsalConfig,
    /// Resource budgets.
    pub resources: ResourceConfig,
    /// Capture requirements.
    pub snapshot: SnapshotConfig,
    /// Images Lifeboat itself uses.
    pub images: ImagesConfig,
    /// Application adapters.
    pub adapters: AdapterConfig,
    /// Per-service overrides.
    pub services: BTreeMap<String, ServiceOverride>,
    /// User-defined checks.
    pub checks: ChecksConfig,
    /// Database comparison policy.
    pub database: DatabasePolicy,
    /// File comparison policy.
    pub files: FilePolicy,
    /// Performance thresholds.
    pub performance: PerformanceConfig,
    /// Reports.
    pub reporting: ReportingConfig,
}

/// User-defined checks.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ChecksConfig {
    /// HTTP checks.
    pub http: Vec<HttpCheck>,
    /// SQL checks.
    pub sql: Vec<SqlCheck>,
}

/// Which deployment to rehearse.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DeploymentConfig {
    /// Compose files, in override order.
    pub compose_files: Vec<String>,
    /// Compose project name, when it differs from Compose's default.
    pub project: Option<String>,
}

/// The proposed upgrade.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CandidateConfig {
    /// `service -> image` replacements.
    pub images: BTreeMap<String, String>,
    /// Environment added or replaced for the candidate only. Not for credentials.
    pub environment: BTreeMap<String, BTreeMap<String, String>>,
    /// `service -> [variable]` read from the Lifeboat process environment, for
    /// new credentials the candidate requires.
    pub environment_from_host: BTreeMap<String, Vec<String>>,
}

/// Order in which the two environments run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    /// Baseline, tear down, then candidate. Lowest memory use.
    #[default]
    Sequential,
    /// Both at once.
    Parallel,
}

/// Whether to rehearse going back after the upgrade.
///
/// Many upgrades cannot be undone: a migration drops a column, or changes data
/// the previous version cannot read. The rehearsal starts the *current* versions
/// on the data the upgrade produced, and reports whether they still work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RollbackMode {
    /// Do not rehearse a rollback.
    #[default]
    Off,
    /// Rehearse it and report the result; it does not change the verdict.
    Check,
    /// Rehearse it, and fail the run when the previous versions cannot be put
    /// back.
    Require,
}

impl RollbackMode {
    /// True when a rollback is rehearsed.
    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Rehearsal behaviour.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RehearsalConfig {
    /// Services left out of the rehearsal.
    pub exclude_services: BTreeSet<String>,
    /// `service:/target` mounts left empty.
    pub skip_mounts: BTreeSet<String>,
    /// Execution strategy.
    pub strategy: Strategy,
    /// Maximum time for all services to become ready.
    pub startup_timeout_secs: u64,
    /// How long services must then stay ready, to expose restart loops.
    pub stability_window_secs: u64,
    /// Leave the rehearsal resources in place when the verdict is not PASS.
    pub keep_on_failure: bool,
    /// Rehearse putting the previous versions back after the upgrade.
    pub rollback: RollbackMode,
    /// The PostgreSQL service to upgrade by export and restore. Set by
    /// `lifeboat upgrade`, never read from a file.
    #[serde(skip)]
    pub upgrade: Option<String>,
}

impl Default for RehearsalConfig {
    fn default() -> Self {
        Self {
            exclude_services: BTreeSet::new(),
            skip_mounts: BTreeSet::new(),
            strategy: Strategy::Sequential,
            startup_timeout_secs: 600,
            stability_window_secs: 20,
            keep_on_failure: false,
            rollback: RollbackMode::Off,
            upgrade: None,
        }
    }
}

/// Limits applied to every rehearsal container.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ResourceConfig {
    /// Memory limit per container.
    pub memory_mb_per_service: u64,
    /// CPU limit per container.
    pub cpus_per_service: f64,
    /// Process limit per container.
    pub pids_per_service: i64,
    /// Free space that must remain after the estimated snapshot.
    pub min_free_disk_mb: u64,
}

impl Default for ResourceConfig {
    fn default() -> Self {
        Self {
            memory_mb_per_service: 1024,
            cpus_per_service: 2.0,
            pids_per_service: 1024,
            min_free_disk_mb: 2048,
        }
    }
}

/// How consistent a captured baseline is, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Consistency {
    /// No statement can be made.
    Unknown,
    /// Files were copied while writers ran; they may not match each other or the
    /// database.
    #[default]
    BestEffort,
    /// As after a power loss: each volume is a point-in-time image.
    CrashConsistent,
    /// The database export is transactionally consistent, and no files are
    /// involved that could disagree with it.
    DatabaseConsistent,
    /// No application writer was running during capture.
    ApplicationConsistent,
}

impl Consistency {
    /// Stable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::BestEffort => "best-effort",
            Self::CrashConsistent => "crash-consistent",
            Self::DatabaseConsistent => "database-consistent",
            Self::ApplicationConsistent => "application-consistent",
        }
    }
}

/// Capture requirements.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SnapshotConfig {
    /// The weakest acceptable classification. A capture that cannot reach it
    /// blocks the run; Lifeboat never stops production to reach it.
    pub require: Consistency,
    /// How long an export waits for a table lock in production before giving up.
    pub lock_wait_timeout_secs: u64,
}

impl Default for SnapshotConfig {
    fn default() -> Self {
        Self {
            require: Consistency::default(),
            lock_wait_timeout_secs: 60,
        }
    }
}

/// Images Lifeboat runs for its own work.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ImagesConfig {
    /// Copies volume data. Needs GNU `cp` and `du`.
    pub helper: String,
    /// Sends HTTP checks and probes isolation. Needs `curl` and `sh`.
    pub probe: String,
}

impl Default for ImagesConfig {
    fn default() -> Self {
        Self {
            // Multi-platform digests, so that a moved tag cannot change what
            // runs with access to your data.
            helper: "debian:bookworm-slim@sha256:\
                     e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e"
                .into(),
            probe: "curlimages/curl:8.17.0@sha256:\
                    935d9100e9ba842cdb060de42472c7ca90cfe9a7c96e4dacb55e79e560b3ff40"
                .into(),
        }
    }
}

/// Adapter selection.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AdapterConfig {
    /// Detect adapters from image names.
    pub auto_detect: bool,
    /// Adapter IDs to apply even if not detected.
    pub enable: Vec<String>,
    /// Additional adapter manifest files.
    pub manifests: Vec<String>,
}

impl Default for AdapterConfig {
    fn default() -> Self {
        Self {
            auto_detect: true,
            enable: Vec::new(),
            manifests: Vec::new(),
        }
    }
}

/// Per-service override.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServiceOverride {
    /// Forces the role, e.g. for a custom PostgreSQL image.
    pub role: Option<ServiceRole>,
    /// Additional fatal log substrings.
    pub fatal_log_patterns: Vec<String>,
}

/// Thresholds above which a difference is reported. Performance findings are
/// informational: samples from a shared host cannot fail a run.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PerformanceConfig {
    /// Startup-time ratio.
    pub startup_ratio: f64,
    /// Memory ratio.
    pub memory_ratio: f64,
    /// Median latency ratio.
    pub latency_ratio: f64,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            startup_ratio: 2.0,
            memory_ratio: 1.5,
            latency_ratio: 2.0,
        }
    }
}

/// A report format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportFormat {
    /// Machine-readable JSON.
    Json,
    /// Standalone HTML.
    Html,
    /// JUnit XML.
    Junit,
}

/// Report preferences.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReportingConfig {
    /// Formats written after each run.
    pub formats: Vec<ReportFormat>,
    /// Log lines kept per service (redacted). Zero stores no logs.
    pub log_lines: u32,
}

impl Default for ReportingConfig {
    fn default() -> Self {
        Self {
            formats: vec![ReportFormat::Json, ReportFormat::Html, ReportFormat::Junit],
            log_lines: 200,
        }
    }
}
