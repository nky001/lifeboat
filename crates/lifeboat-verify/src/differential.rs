//! Differential analysis: baseline evidence against candidate evidence.
//!
//! Pure and deterministic. The same observations and policy always produce the
//! same findings, in the same order.

use std::collections::BTreeSet;

use lifeboat_core::checks::{DatabasePolicy, FilePolicy};
use lifeboat_core::evidence::{
    Category, CheckResult, CheckStatus, CompareRule, FileManifest, Measurement, Observation,
};
use lifeboat_core::report::RollbackStatus;
use lifeboat_core::verdict::{Coverage, Finding, FindingKind};

/// Ratios above which a measurement is worth mentioning.
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// Startup time.
    pub startup_ratio: f64,
    /// Memory.
    pub memory_ratio: f64,
    /// Median latency.
    pub latency_ratio: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            startup_ratio: 2.0,
            memory_ratio: 1.5,
            latency_ratio: 2.0,
        }
    }
}

/// Absolute differences too small to report whatever the ratio.
const STARTUP_FLOOR_MS: u64 = 3000;
const MEMORY_FLOOR_BYTES: u64 = 64 * 1024 * 1024;
const LATENCY_FLOOR_MS: u64 = 100;

/// Longest list of names quoted in one finding.
const EXAMPLES: usize = 10;

/// Comparison inputs besides the observations.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// Database rules.
    pub database: DatabasePolicy,
    /// File rules.
    pub files: FilePolicy,
    /// Performance thresholds.
    pub thresholds: Thresholds,
}

/// Compares two environments.
pub fn compare(
    baseline: &Observation,
    candidate: &Observation,
    policy: &Policy,
) -> (Vec<Finding>, Coverage) {
    let mut findings = Vec::new();
    checks(baseline, candidate, "candidate", &mut findings);
    databases(baseline, candidate, &policy.database, &mut findings);
    files(baseline, candidate, &policy.files, &mut findings);
    performance(baseline, candidate, policy.thresholds, &mut findings);
    findings.sort_by(|a, b| {
        b.blocking
            .cmp(&a.blocking)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.category.cmp(&b.category))
            .then_with(|| a.title.cmp(&b.title))
    });
    let coverage = coverage(baseline, candidate, policy);
    (findings, coverage)
}

/// What rehearsing a rollback found.
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackAssessment {
    /// Conclusion.
    pub status: RollbackStatus,
    /// One-paragraph explanation.
    pub summary: String,
    /// What went wrong or could not be checked, ready for the report. Empty when
    /// the rollback is safe.
    pub findings: Vec<Finding>,
}

/// Judges a rollback: the previous versions running on the data the upgrade
/// produced (`rolled_back`), against the same versions on the original data
/// (`baseline`).
///
/// Only what a rollback must preserve is compared: that every service runs, and
/// that each check which passed before still passes. Schema and row counts are
/// not compared with the baseline, because they are exactly what the upgrade
/// changed. With `required`, a failure blocks the run; otherwise it is reported
/// without changing the verdict.
pub fn assess_rollback(
    baseline: &Observation,
    rolled_back: &Observation,
    required: bool,
) -> RollbackAssessment {
    let mut found = Vec::new();
    checks(baseline, rolled_back, "rollback", &mut found);
    // A check that failed before the upgrade is reported by the main comparison,
    // and improvements are not a rollback concern.
    found.retain(|f| {
        matches!(
            f.kind,
            FindingKind::Regression | FindingKind::IntegrityViolation | FindingKind::Unverifiable
        )
    });
    let broken = found.iter().any(|f| {
        matches!(
            f.kind,
            FindingKind::Regression | FindingKind::IntegrityViolation
        )
    });
    let unclear = found.iter().any(|f| f.kind == FindingKind::Unverifiable);
    let passed = rolled_back
        .checks
        .iter()
        .filter(|c| c.mandatory && c.status == CheckStatus::Passed)
        .count();
    let first = found.first().map(|f| f.title.clone()).unwrap_or_default();

    for f in &mut found {
        f.title = format!("Rollback: {}", f.title);
        f.blocking = f.blocking && required;
        if matches!(
            f.kind,
            FindingKind::Regression | FindingKind::IntegrityViolation
        ) {
            f.remediation = Some(
                "The previous version does not work on the upgraded data, so going back would \
                 need a restore of the data from before the upgrade. Take a backup or restore \
                 point before upgrading, or make the migration backward compatible (add first, \
                 remove in a later release)."
                    .into(),
            );
        }
    }

    let (status, summary) = if broken {
        (
            RollbackStatus::Unsafe,
            format!(
                "The previous versions did not work on the upgraded data ({first}). Going back \
                 would need a restore of the data from before the upgrade."
            ),
        )
    } else if unclear || passed == 0 {
        (
            RollbackStatus::Unverified,
            if passed == 0 {
                "The rollback produced no passing mandatory check, so nothing can be said about \
                 it."
                .to_owned()
            } else {
                format!("The rollback could not be fully checked ({first}).")
            },
        )
    } else {
        (
            RollbackStatus::Safe,
            format!(
                "The previous versions started on the upgraded data and passed the {passed} \
                 mandatory checks they passed before. This covers the database and what the \
                 checks exercise; files changed by the upgrade were not carried back."
            ),
        )
    };
    RollbackAssessment {
        status,
        summary,
        findings: found,
    }
}

fn finding(
    kind: FindingKind,
    category: Category,
    blocking: bool,
    title: impl Into<String>,
    evidence: impl Into<String>,
) -> Finding {
    Finding {
        kind,
        category,
        blocking,
        title: title.into(),
        evidence: evidence.into(),
        remediation: None,
    }
}

/// `subject` names the environment compared with the baseline: `candidate`, or
/// `rollback` when the previous versions run on the upgraded data.
fn checks(baseline: &Observation, candidate: &Observation, subject: &str, out: &mut Vec<Finding>) {
    use CheckStatus::{Failed, Passed, Unavailable};
    for after in &candidate.checks {
        let before = baseline.check(&after.id);
        match (before.map(|c| c.status), after.status) {
            (Some(Passed), Failed) => out.push(finding(
                FindingKind::Regression,
                after.category,
                after.mandatory,
                format!("{} — passed before, fails after", after.title),
                format!("{subject}: {}", after.detail),
            )),
            (Some(Failed), Failed) => out.push(finding(
                FindingKind::PreExisting,
                after.category,
                after.mandatory,
                format!("{} — fails on the current version too", after.title),
                format!(
                    "baseline: {}; {subject}: {}",
                    before.map_or("", |c| c.detail.as_str()),
                    after.detail
                ),
            )),
            (None | Some(Unavailable), Failed) => out.push(finding(
                FindingKind::Unverifiable,
                after.category,
                after.mandatory,
                format!("{} — fails, with no baseline to compare", after.title),
                format!("{subject}: {}", after.detail),
            )),
            (_, Unavailable) => out.push(finding(
                FindingKind::Unverifiable,
                after.category,
                after.mandatory,
                format!("{} — could not be evaluated", after.title),
                after.detail.clone(),
            )),
            (Some(Failed), Passed) if establishes_baseline(after) => out.push(finding(
                FindingKind::Unverifiable,
                after.category,
                after.mandatory,
                format!("{} — failed on the current version", after.title),
                format!(
                    "the current version did not run properly, so there is no trustworthy \
                     baseline to compare the upgrade with. Baseline: {}",
                    before.map_or("", |c| c.detail.as_str())
                ),
            )),
            (Some(Failed), Passed) => out.push(finding(
                FindingKind::ExpectedChange,
                after.category,
                false,
                format!("{} — now passes", after.title),
                after.detail.clone(),
            )),
            (None, Passed) if !after.measurements.is_empty() => out.push(finding(
                FindingKind::Unverifiable,
                after.category,
                after.mandatory,
                format!("{} — has no baseline to compare", after.title),
                "the check did not run on the current version",
            )),
            (None | Some(Unavailable), Passed) | (Some(Passed), Passed) => {}
        }
        if let Some(before) = before {
            measurements(before, after, subject, out);
        }
    }
    for before in &baseline.checks {
        if candidate.check(&before.id).is_none() {
            out.push(finding(
                FindingKind::Unverifiable,
                before.category,
                before.mandatory,
                format!("{} — not evaluated on the {subject}", before.title),
                "the check ran on the baseline only",
            ));
        }
    }
}

/// Checks that decide whether an environment is usable evidence at all:
/// containers running properly, and the database being readable.
fn establishes_baseline(check: &CheckResult) -> bool {
    check.category == Category::Infrastructure || check.id.ends_with(":readable")
}

fn measurements(before: &CheckResult, after: &CheckResult, subject: &str, out: &mut Vec<Finding>) {
    for current in &after.measurements {
        let previous: Option<&Measurement> =
            before.measurements.iter().find(|m| m.name == current.name);
        let pair = previous
            .and_then(|p| p.value.as_ref())
            .zip(current.value.as_ref());
        let title = format!("{}: {}", after.title, current.name);
        let Some((old, new)) = pair else {
            // When the candidate check itself did not pass, that is already a
            // finding. When it passed, a missing value on either side means the
            // guarantee the user asked for was not checked.
            if after.status == CheckStatus::Passed {
                out.push(finding(
                    FindingKind::Unverifiable,
                    after.category,
                    after.mandatory,
                    title,
                    "the value could not be read in both environments",
                ));
            }
            continue;
        };
        let holds = match current.rule {
            CompareRule::Equal => Some(old == new),
            CompareRule::NotDecreased => ordered(new, old).map(|o| o.is_ge()),
            CompareRule::NotIncreased => ordered(new, old).map(|o| o.is_le()),
        };
        match holds {
            Some(true) => {}
            Some(false) => {
                let integrity = after.category == Category::Database
                    && current.rule == CompareRule::NotDecreased;
                out.push(finding(
                    if integrity {
                        FindingKind::IntegrityViolation
                    } else {
                        FindingKind::Regression
                    },
                    after.category,
                    after.mandatory,
                    title,
                    format!("baseline {old}, {subject} {new} (rule: {:?})", current.rule),
                ));
            }
            None => out.push(finding(
                FindingKind::Unverifiable,
                after.category,
                after.mandatory,
                title,
                format!("{old} and {new} are not comparable numbers"),
            )),
        }
    }
}

fn ordered(left: &serde_json::Value, right: &serde_json::Value) -> Option<std::cmp::Ordering> {
    match (left.as_i64(), right.as_i64()) {
        (Some(l), Some(r)) => Some(l.cmp(&r)),
        _ => left.as_f64()?.partial_cmp(&right.as_f64()?),
    }
}

fn list(items: &[String]) -> String {
    let shown = items
        .iter()
        .take(EXAMPLES)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > EXAMPLES {
        format!("{shown} … and {} more", items.len() - EXAMPLES)
    } else {
        shown
    }
}

fn databases(
    baseline: &Observation,
    candidate: &Observation,
    policy: &DatabasePolicy,
    out: &mut Vec<Finding>,
) {
    let protected: BTreeSet<&str> = policy.protected_tables.iter().map(String::as_str).collect();
    let mut protected_seen: BTreeSet<&str> = BTreeSet::new();

    for (service, before) in &baseline.databases {
        let Some(after) = candidate.databases.get(service) else {
            out.push(finding(
                FindingKind::Unverifiable,
                Category::Database,
                true,
                format!("{service}: candidate database state is unavailable"),
                "schema and row counts could not be collected after the upgrade",
            ));
            // Avoid also reporting each protected table as missing.
            protected_seen.extend(&protected);
            continue;
        };
        let mut added_tables = Vec::new();
        let mut column_changes = Vec::new();
        let mut review = Vec::new();

        for (name, old) in &before.tables {
            let is_protected = protected.contains(name.as_str());
            if is_protected {
                protected_seen.insert(name);
            }
            let kind = if is_protected {
                FindingKind::IntegrityViolation
            } else {
                FindingKind::ChangeForReview
            };
            match after.tables.get(name) {
                None if is_protected => out.push(finding(
                    kind,
                    Category::Database,
                    true,
                    format!("{service}: protected table {name} no longer exists"),
                    format!("it held {} rows before the upgrade", old.rows),
                )),
                None => review.push(format!("{name} removed ({} rows)", old.rows)),
                Some(new) => {
                    if new.rows < old.rows {
                        let delta = format!(
                            "{name}: {} → {} rows ({} fewer)",
                            old.rows,
                            new.rows,
                            old.rows - new.rows
                        );
                        if is_protected {
                            out.push(finding(
                                kind,
                                Category::Database,
                                true,
                                format!("{service}: rows lost from protected table {name}"),
                                delta,
                            ));
                        } else {
                            review.push(delta);
                        }
                    }
                    for (column, data_type) in &old.columns {
                        match new.columns.get(column) {
                            None => column_changes.push(format!("{name}.{column} removed")),
                            Some(t) if t != data_type => {
                                column_changes.push(format!("{name}.{column}: {data_type} → {t}"))
                            }
                            Some(_) => {}
                        }
                    }
                }
            }
        }
        added_tables.extend(
            after
                .tables
                .keys()
                .filter(|k| !before.tables.contains_key(*k))
                .cloned(),
        );

        if !added_tables.is_empty() {
            out.push(finding(
                FindingKind::ExpectedChange,
                Category::Database,
                false,
                format!(
                    "{service}: {} tables added by the upgrade",
                    added_tables.len()
                ),
                list(&added_tables),
            ));
        }
        if !column_changes.is_empty() {
            out.push(finding(
                FindingKind::ChangeForReview,
                Category::Database,
                false,
                format!(
                    "{service}: {} columns removed or retyped",
                    column_changes.len()
                ),
                list(&column_changes),
            ));
        }
        if !review.is_empty() {
            out.push(finding(
                FindingKind::ChangeForReview,
                Category::Database,
                false,
                format!("{service}: unprotected tables shrank or disappeared"),
                list(&review),
            ));
        }
        let broken: Vec<String> = after
            .invalid_objects
            .iter()
            .filter(|o| !before.invalid_objects.contains(o))
            .cloned()
            .collect();
        if !broken.is_empty() {
            out.push(finding(
                FindingKind::IntegrityViolation,
                Category::Database,
                true,
                format!("{service}: the upgrade left invalid indexes or constraints"),
                list(&broken),
            ));
        }
    }

    // A protection that matches nothing (a typo, a renamed table) must not pass
    // silently.
    for name in protected.difference(&protected_seen) {
        out.push(finding(
            FindingKind::Unverifiable,
            Category::Database,
            true,
            format!("protected table {name} was not found in the baseline"),
            "check the `schema.table` name; nothing was protected by this entry",
        ));
    }
}

/// A manifest flattened to `service:/mount/relative` paths, without ignored ones.
fn flatten<'a>(
    observation: &'a Observation,
    ignored: &[String],
) -> impl Iterator<Item = (String, &'a lifeboat_core::evidence::FileEntry)> {
    observation.files.iter().flat_map(move |(mount, manifest)| {
        let manifest: &FileManifest = manifest;
        manifest.iter().filter_map(move |(path, entry)| {
            let full = format!("{}/{path}", mount.trim_end_matches('/'));
            (!ignored.iter().any(|p| within(&full, p))).then_some((full, entry))
        })
    })
}

/// True when `path` equals `prefix` or lies inside it.
fn within(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn files(
    baseline: &Observation,
    candidate: &Observation,
    policy: &FilePolicy,
    out: &mut Vec<Finding>,
) {
    let before: std::collections::BTreeMap<_, _> = flatten(baseline, &policy.ignored).collect();
    let after: std::collections::BTreeMap<_, _> = flatten(candidate, &policy.ignored).collect();

    for mount in baseline.files.keys() {
        if !candidate.files.contains_key(mount) {
            out.push(finding(
                FindingKind::Unverifiable,
                Category::Files,
                true,
                format!("files of {mount} could not be read after the upgrade"),
                "no candidate manifest is available",
            ));
        }
    }

    let comparable = |path: &str| candidate.files.keys().any(|mount| within(path, mount));
    let mut missing = Vec::new();
    let mut modified = Vec::new();
    let mut protected_missing = Vec::new();
    let mut protected_modified = Vec::new();
    for (path, old) in &before {
        if !comparable(path) {
            continue;
        }
        let protected = policy.protected.iter().any(|p| within(path, p));
        match after.get(path) {
            None if protected => protected_missing.push(path.clone()),
            None => missing.push(path.clone()),
            Some(new) if new.digest != old.digest => {
                if protected {
                    protected_modified.push(path.clone());
                } else {
                    modified.push(path.clone());
                }
            }
            Some(_) => {}
        }
    }

    for (paths, verb) in [
        (protected_missing, "missing"),
        (protected_modified, "changed"),
    ] {
        if !paths.is_empty() {
            out.push(finding(
                FindingKind::IntegrityViolation,
                Category::Files,
                true,
                format!(
                    "{} protected files are {verb} after the upgrade",
                    paths.len()
                ),
                list(&paths),
            ));
        }
    }
    for (paths, verb) in [(missing, "missing"), (modified, "changed")] {
        if !paths.is_empty() {
            out.push(finding(
                FindingKind::ChangeForReview,
                Category::Files,
                false,
                format!(
                    "{} unprotected files are {verb} after the upgrade",
                    paths.len()
                ),
                list(&paths),
            ));
        }
    }
    for prefix in &policy.protected {
        if !before.keys().any(|path| within(path, prefix)) {
            out.push(finding(
                FindingKind::Unverifiable,
                Category::Files,
                true,
                format!("protected path {prefix} matched no files in the baseline"),
                "check the path; nothing was protected by this entry",
            ));
        }
    }
}

fn exceeds(old: u64, new: u64, ratio: f64, floor: u64) -> bool {
    // Precision loss is irrelevant at these magnitudes.
    new.saturating_sub(old) >= floor && new as f64 >= old as f64 * ratio
}

fn performance(
    baseline: &Observation,
    candidate: &Observation,
    thresholds: Thresholds,
    out: &mut Vec<Finding>,
) {
    let mut report = |title: String, evidence: String| {
        out.push(finding(
            FindingKind::PerformanceChange,
            Category::Infrastructure,
            false,
            title,
            format!("{evidence}. Uncontrolled measurement on a shared host; informational only."),
        ));
    };
    let (before, after) = (&baseline.metrics, &candidate.metrics);
    if let (Some(old), Some(new)) = (before.startup_ms, after.startup_ms)
        && exceeds(old, new, thresholds.startup_ratio, STARTUP_FLOOR_MS)
    {
        report(
            "startup is slower".into(),
            format!("{old} ms → {new} ms, one sample each"),
        );
    }
    for (service, new) in &after.memory_bytes {
        if let Some(old) = before.memory_bytes.get(service)
            && exceeds(*old, *new, thresholds.memory_ratio, MEMORY_FLOOR_BYTES)
        {
            report(
                format!("{service} uses more memory"),
                format!("{} MiB → {} MiB, one sample each", old >> 20, new >> 20),
            );
        }
    }
    for (check, new) in &after.latency_ms {
        if let Some(old) = before.latency_ms.get(check)
            && exceeds(*old, *new, thresholds.latency_ratio, LATENCY_FLOOR_MS)
        {
            report(
                format!("{check} responds more slowly"),
                format!("median {old} ms → {new} ms"),
            );
        }
    }
}

/// Comparisons made here are evidence too, so they are tallied with the checks:
/// each mount or database compared, and, as mandatory, each protection that
/// actually matched something.
fn comparisons(
    baseline: &Observation,
    candidate: &Observation,
    policy: &Policy,
) -> Vec<(Category, CheckStatus, bool)> {
    let mounts = baseline
        .files
        .keys()
        .filter(|m| candidate.files.contains_key(*m))
        .map(|_| (Category::Files, CheckStatus::Passed, false));
    let databases = baseline
        .databases
        .keys()
        .filter(|d| candidate.databases.contains_key(*d))
        .map(|_| (Category::Database, CheckStatus::Passed, false));
    let compared_files: Vec<String> = flatten(baseline, &policy.files.ignored)
        .map(|(path, _)| path)
        .collect();
    let files = policy
        .files
        .protected
        .iter()
        .filter(|p| compared_files.iter().any(|path| within(path, p)))
        .map(|_| (Category::Files, CheckStatus::Passed, true));
    let tables = policy
        .database
        .protected_tables
        .iter()
        .filter(|table| {
            baseline.databases.iter().any(|(service, state)| {
                state.tables.contains_key(*table) && candidate.databases.contains_key(service)
            })
        })
        .map(|_| (Category::Database, CheckStatus::Passed, true));
    mounts.chain(databases).chain(files).chain(tables).collect()
}

fn coverage(baseline: &Observation, candidate: &Observation, policy: &Policy) -> Coverage {
    let mut coverage = Coverage::from_statuses(
        candidate
            .checks
            .iter()
            .map(|c| (c.category, c.status, c.mandatory)),
    );
    for (category, _, mandatory) in comparisons(baseline, candidate, policy) {
        for entry in coverage
            .categories
            .iter_mut()
            .filter(|c| c.category == category)
        {
            // A comparison is "evaluated" whatever it found; findings say what.
            entry.evaluated += 1;
            entry.mandatory += usize::from(mandatory);
        }
    }
    let has = |prefix: &str| candidate.checks.iter().any(|c| c.id.starts_with(prefix));
    let mut gaps = Vec::new();
    if !has("http:") {
        gaps.push("Application behaviour: no HTTP checks ran.");
    }
    if candidate.databases.is_empty() {
        gaps.push("Database: no PostgreSQL schema or row counts were collected.");
    } else {
        if !has("sql:") {
            gaps.push("Database content: no SQL checks ran.");
        }
        if policy.database.protected_tables.is_empty() {
            gaps.push("Data loss: no tables are protected; shrinking tables are only listed.");
        }
        gaps.push("Row values: only schema and row counts are compared, not cell contents.");
    }
    if candidate.files.is_empty() {
        gaps.push("Files: no persistent files were compared.");
    } else if policy.files.protected.is_empty() {
        gaps.push("Files: nothing is protected; missing or changed files are only listed.");
    }
    gaps.push("External services: all outbound traffic is blocked, so integrations are untested.");
    gaps.push("Anything not named by a check, including background jobs and user interfaces.");
    coverage.not_verified = gaps.into_iter().map(str::to_owned).collect();
    coverage
}

#[cfg(test)]
mod tests;
