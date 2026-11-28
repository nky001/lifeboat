//! Resource ownership.
//!
//! Lifeboat only ever deletes a Docker resource that carries *all* of the
//! ownership labels with the expected values. A name that merely looks like a
//! Lifeboat name is never sufficient.

use std::collections::BTreeMap;

use crate::ids::{InstallId, RunId};

/// Marks a resource as created by Lifeboat.
pub const LABEL_MANAGED: &str = "io.lifeboat.managed";
/// Identifies the installation (state directory) that created it.
pub const LABEL_INSTALL: &str = "io.lifeboat.install-id";
/// Identifies the run that created it.
pub const LABEL_RUN: &str = "io.lifeboat.run-id";
/// What the resource is for.
pub const LABEL_PURPOSE: &str = "io.lifeboat.purpose";

/// The labels for a new resource.
pub fn labels(install: &InstallId, run: &RunId, purpose: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (LABEL_MANAGED.to_owned(), "true".to_owned()),
        (LABEL_INSTALL.to_owned(), install.to_string()),
        (LABEL_RUN.to_owned(), run.to_string()),
        (LABEL_PURPOSE.to_owned(), purpose.to_owned()),
    ])
}

/// True only when the labels prove this installation created the resource for
/// this run.
pub fn is_owned_by(found: &BTreeMap<String, String>, install: &InstallId, run: &RunId) -> bool {
    let has = |key: &str, value: &str| found.get(key).is_some_and(|v| v == value);
    has(LABEL_MANAGED, "true")
        && has(LABEL_INSTALL, install.as_str())
        && has(LABEL_RUN, run.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_requires_every_label_to_match() {
        let install: InstallId = "inst-a".parse().unwrap();
        let run: RunId = "run-a".parse().unwrap();
        let full = labels(&install, &run, "net");
        assert!(is_owned_by(&full, &install, &run));
        for key in [LABEL_MANAGED, LABEL_INSTALL, LABEL_RUN] {
            let mut partial = full.clone();
            partial.remove(key);
            assert!(!is_owned_by(&partial, &install, &run), "without {key}");
        }
        assert!(!is_owned_by(&full, &"inst-b".parse().unwrap(), &run));
        assert!(!is_owned_by(&full, &install, &"run-b".parse().unwrap()));
        assert!(!is_owned_by(&BTreeMap::new(), &install, &run));
    }
}
