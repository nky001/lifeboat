//! Upgrading a PostgreSQL server by export and restore.
//!
//! The rehearsal moves the database exactly as the generated script will, so a
//! passing run is evidence about the steps the operator then runs, not only
//! about the versions.

use std::collections::{BTreeMap, BTreeSet};

use lifeboat_core::deployment::{Mount, MountKind, Service, ServiceRole};
use lifeboat_core::evidence::Category;
use lifeboat_core::policy::{Assessment, Issue, Severity};
use lifeboat_core::verdict::{Finding, FindingKind};

use crate::plan::{PlannedService, is_database_managed_mount, is_first_boot_mount};

pub(crate) mod procedure;
pub mod runbook;

/// Differences listed in a finding before it is cut short.
const SHOWN_DIFFERENCES: usize = 10;

/// The database service a run upgrades by export and restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradePlan {
    /// Service name.
    pub service: String,
    /// Where production mounts the data volume.
    pub data_target: String,
}

fn blocker(code: &str, service: &str, message: String, remediation: &str) -> Issue {
    Issue {
        severity: Severity::Blocker,
        code: code.into(),
        service: Some(service.to_owned()),
        message,
        remediation: remediation.into(),
    }
}

/// The mounts holding a server's data directory.
fn data_mounts(service: &Service) -> Vec<&Mount> {
    service
        .mounts
        .iter()
        .filter(|m| !matches!(m.kind, MountKind::Tmpfs))
        .filter(|m| is_database_managed_mount(service, &m.target))
        .filter(|m| !is_first_boot_mount(service, &m.target))
        .collect()
}

/// Checks that an upgrade can be both rehearsed and carried out by a script.
/// Every reason it cannot becomes a blocker.
pub(crate) fn plan_upgrade(
    name: &str,
    services: &BTreeMap<String, PlannedService>,
    assessment: &mut Assessment,
) -> Option<UpgradePlan> {
    let Some(planned) = services
        .get(name)
        .filter(|p| p.service.role == ServiceRole::Postgres)
    else {
        assessment.push(blocker(
            "upgrade-not-postgres",
            name,
            format!("{name:?} is not a rehearsed PostgreSQL service"),
            "Name the Compose service that runs PostgreSQL. For a custom image, set \
             `services.<name>.role = \"postgres\"` in lifeboat.toml.",
        ));
        return None;
    };
    if planned.candidate.reference == planned.baseline.reference {
        assessment.push(blocker(
            "upgrade-same-image",
            name,
            "the new image is the one production already uses".into(),
            "Pass a different image with --to.",
        ));
    }
    if services.values().any(|p| !p.candidate_env.is_empty()) {
        assessment.push(blocker(
            "upgrade-environment-change",
            name,
            "a script cannot carry environment changes without storing their values".into(),
            "Upgrade the database first, then rehearse the configuration change with `check`.",
        ));
    }

    let mounts = data_mounts(&planned.service);
    let mount = match mounts.as_slice() {
        [mount]
            if !mount.read_only
                && matches!(mount.kind, MountKind::Volume(_) | MountKind::Bind(_)) =>
        {
            *mount
        }
        _ => {
            assessment.push(blocker(
                "upgrade-data-mount",
                name,
                "the data directory must be exactly one writable named volume or bind mount".into(),
                "Give the database's data directory a named volume first.",
            ));
            return None;
        }
    };
    let shared = services
        .iter()
        .filter(|(other, _)| other.as_str() != name)
        .any(|(_, p)| p.service.mounts.iter().any(|m| m.kind == mount.kind));
    if shared {
        assessment.push(blocker(
            "upgrade-data-shared",
            name,
            "another service mounts the database's data directory".into(),
            "Only the database may use its data directory.",
        ));
    }
    Some(UpgradePlan {
        service: name.to_owned(),
        data_target: mount.target.clone(),
    })
}

fn listed(lines: &BTreeSet<&String>) -> String {
    let mut out: Vec<&str> = lines
        .iter()
        .take(SHOWN_DIFFERENCES)
        .map(|l| l.as_str())
        .collect();
    let rest = lines.len().saturating_sub(out.len());
    let more = format!("and {rest} more");
    if rest > 0 {
        out.push(&more);
    }
    out.join("; ")
}

/// Compares what the server held before and after it was moved.
pub(crate) fn inventory_findings(
    service: &str,
    before: &[String],
    after: &[String],
) -> Vec<Finding> {
    if before.is_empty() || after.is_empty() {
        return vec![Finding {
            kind: FindingKind::Unverifiable,
            category: Category::Database,
            blocking: true,
            title: format!("{service}: the moved data could not be compared"),
            evidence: "An inventory of the database is missing on at least one side.".into(),
            remediation: Some("See the database startup errors in this report.".into()),
        }];
    }
    let before: BTreeSet<&String> = before.iter().collect();
    let after: BTreeSet<&String> = after.iter().collect();
    let lost: BTreeSet<&String> = before.difference(&after).copied().collect();
    let added: BTreeSet<&String> = after.difference(&before).copied().collect();
    if lost.is_empty() && added.is_empty() {
        return Vec::new();
    }
    let mut evidence = Vec::new();
    if !lost.is_empty() {
        evidence.push(format!("only before: {}", listed(&lost)));
    }
    if !added.is_empty() {
        evidence.push(format!("only after: {}", listed(&added)));
    }
    vec![Finding {
        kind: FindingKind::Regression,
        category: Category::Database,
        blocking: true,
        title: format!("{service}: the data differs after the move"),
        evidence: evidence.join(". "),
        remediation: Some("Do not upgrade this way until the difference is explained.".into()),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|l| (*l).to_owned()).collect()
    }

    #[test]
    fn identical_inventories_raise_nothing() {
        let same = lines(&["app: table public.a rows=3"]);
        assert!(inventory_findings("db", &same, &same).is_empty());
    }

    #[test]
    fn a_lost_row_blocks_and_is_named() {
        let findings = inventory_findings(
            "db",
            &lines(&["app: table public.a rows=3"]),
            &lines(&["app: table public.a rows=2"]),
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].kind, FindingKind::Regression);
        assert!(findings[0].blocking);
        assert!(findings[0].evidence.contains("rows=3"));
        assert!(findings[0].evidence.contains("rows=2"));
    }

    #[test]
    fn a_missing_inventory_is_never_a_match() {
        let findings = inventory_findings("db", &[], &[]);
        assert_eq!(findings[0].kind, FindingKind::Unverifiable);
        assert!(findings[0].blocking);
    }

    #[test]
    fn long_differences_are_cut_short() {
        let before: Vec<String> = (10..40).map(|i| format!("t{i}")).collect();
        let findings = inventory_findings("db", &before, &lines(&["x"]));
        assert!(findings[0].evidence.contains("and 20 more"));
    }
}
