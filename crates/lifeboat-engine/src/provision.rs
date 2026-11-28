//! The only path that creates or deletes engine resources.
//!
//! Creation records intent in the journal *before* calling the engine. Deletion
//! re-reads the resource's labels and refuses unless they prove that this
//! installation created it for this run. No other module calls a `remove_*`
//! method of the runtime.

use lifeboat_core::ids::{InstallId, RunId};
use lifeboat_core::ownership::{LABEL_RUN, is_owned_by, labels};
use lifeboat_core::runtime::{
    ContainerRuntime, ContainerSpec, NetworkSpec, ResourceKind, VolumeSpec,
};
use lifeboat_journal::{Journal, ResourceStatus};

use crate::{EngineError, EngineResult};

/// Creates resources for one run.
#[derive(Debug, Clone, Copy)]
pub struct Provisioner<'a> {
    /// Runtime.
    pub runtime: &'a dyn ContainerRuntime,
    /// Journal.
    pub journal: &'a Journal,
    /// Run.
    pub run: &'a RunId,
}

impl Provisioner<'_> {
    /// The deterministic engine name of a resource.
    pub fn name(&self, purpose: &str) -> String {
        format!("lifeboat-{}-{purpose}", self.run)
    }

    fn record(
        &self,
        kind: ResourceKind,
        name: &str,
        purpose: &str,
        status: ResourceStatus,
    ) -> EngineResult<()> {
        self.journal
            .record_resource(self.run, kind, name, purpose, status)?;
        Ok(())
    }

    /// Creates a volume and returns its name.
    pub async fn volume(&self, purpose: &str) -> EngineResult<String> {
        let name = self.name(purpose);
        self.record(
            ResourceKind::Volume,
            &name,
            purpose,
            ResourceStatus::Intended,
        )?;
        self.runtime
            .create_volume(&VolumeSpec {
                name: name.clone(),
                labels: labels(self.journal.install_id(), self.run, purpose),
            })
            .await?;
        self.record(
            ResourceKind::Volume,
            &name,
            purpose,
            ResourceStatus::Created,
        )?;
        Ok(name)
    }

    /// Creates an isolated network and returns its name.
    pub async fn network(&self, purpose: &str) -> EngineResult<String> {
        let name = self.name(purpose);
        self.record(
            ResourceKind::Network,
            &name,
            purpose,
            ResourceStatus::Intended,
        )?;
        self.runtime
            .create_network(&NetworkSpec {
                name: name.clone(),
                labels: labels(self.journal.install_id(), self.run, purpose),
            })
            .await?;
        self.record(
            ResourceKind::Network,
            &name,
            purpose,
            ResourceStatus::Created,
        )?;
        Ok(name)
    }

    /// Creates a container, assigning its name and ownership labels, and returns
    /// the name.
    pub async fn container(&self, purpose: &str, mut spec: ContainerSpec) -> EngineResult<String> {
        // Host paths are only ever readable by a network-less capture helper.
        if !spec.capture_sources.is_empty() && spec.network.is_some() {
            return Err(EngineError::Blocked(format!(
                "internal safety check: container {purpose:?} combines a host mount with a network"
            )));
        }
        let name = self.name(purpose);
        spec.name.clone_from(&name);
        spec.labels = labels(self.journal.install_id(), self.run, purpose);
        self.record(
            ResourceKind::Container,
            &name,
            purpose,
            ResourceStatus::Intended,
        )?;
        self.runtime.create_container(&spec).await?;
        self.record(
            ResourceKind::Container,
            &name,
            purpose,
            ResourceStatus::Created,
        )?;
        Ok(name)
    }

    /// Removes one resource of this run, after verifying ownership.
    pub async fn destroy(&self, kind: ResourceKind, name: &str) -> EngineResult<Removal> {
        let removal = destroy(
            self.runtime,
            self.journal.install_id(),
            self.run,
            kind,
            name,
        )
        .await?;
        if removal != Removal::Refused {
            self.record(kind, name, "", ResourceStatus::Removed)?;
        }
        Ok(removal)
    }
}

/// Outcome of a deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Deleted.
    Removed,
    /// Did not exist.
    Missing,
    /// Exists but is not provably ours; left untouched.
    Refused,
}

async fn destroy(
    runtime: &dyn ContainerRuntime,
    install: &InstallId,
    run: &RunId,
    kind: ResourceKind,
    name: &str,
) -> EngineResult<Removal> {
    let found = match kind {
        ResourceKind::Container => runtime.inspect_container(name).await?.map(|c| c.labels),
        ResourceKind::Network => runtime.inspect_network(name).await?.map(|n| n.labels),
        ResourceKind::Volume => runtime.inspect_volume(name).await?.map(|v| v.labels),
    };
    let Some(found) = found else {
        return Ok(Removal::Missing);
    };
    if !is_owned_by(&found, install, run) {
        return Ok(Removal::Refused);
    }
    match kind {
        ResourceKind::Container => runtime.remove_container(name).await?,
        ResourceKind::Network => runtime.remove_network(name).await?,
        ResourceKind::Volume => runtime.remove_volume(name).await?,
    }
    Ok(Removal::Removed)
}

/// What a cleanup did.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct CleanupReport {
    /// Resources deleted.
    pub removed: Vec<String>,
    /// Resources left alone because ownership could not be proven.
    pub refused: Vec<String>,
    /// Resources that could not be deleted, with the reason.
    pub failed: Vec<String>,
}

impl CleanupReport {
    /// True when nothing of the run is left behind.
    pub fn is_complete(&self) -> bool {
        self.refused.is_empty() && self.failed.is_empty()
    }
}

/// Passes over the remaining resources before cleanup gives up.
const MAX_PASSES: u32 = 4;
/// Pause before pass `n` is `n` times this, giving the engine time to finish.
const PASS_BACKOFF: std::time::Duration = std::time::Duration::from_millis(500);

/// Removes everything a run created. Safe to repeat. Combines the journal with a
/// label sweep of the engine, and keeps going after individual failures.
///
/// A request that was in flight when a process died can still be completed by
/// the engine while cleanup runs, for example a container appearing after it was
/// looked for and then pinning volumes. So cleanup repeats, a bounded number of
/// times, until a sweep finds nothing left.
///
/// `keep` filters by purpose, letting a resume retain the captured snapshot.
pub async fn cleanup_run(
    provisioner: Provisioner<'_>,
    keep: &(dyn Fn(&str) -> bool + Sync),
) -> EngineResult<CleanupReport> {
    let mut report = CleanupReport::default();
    let mut targets = remaining(provisioner, keep).await?;
    for pass in 1..=MAX_PASSES {
        // Only the latest pass says what is still stuck.
        report.refused.clear();
        report.failed.clear();
        for (kind, name) in targets {
            let described = format!("{} {name}", kind.as_str());
            match provisioner.destroy(kind, &name).await {
                Ok(Removal::Removed) => report.removed.push(described),
                Ok(Removal::Missing) => {}
                Ok(Removal::Refused) => report.refused.push(described),
                Err(error) => report.failed.push(format!("{described}: {error}")),
            }
        }
        targets = remaining(provisioner, keep).await?;
        // Refused resources stay in the journal on purpose and never become
        // removable, so they are not a reason to try again.
        let only_refused = targets.iter().all(|(kind, name)| {
            report
                .refused
                .contains(&format!("{} {name}", kind.as_str()))
        });
        if only_refused {
            break;
        }
        if pass == MAX_PASSES {
            for (kind, name) in &targets {
                let described = format!("{} {name}", kind.as_str());
                let known = report.refused.contains(&described)
                    || report.failed.iter().any(|f| f.starts_with(&described));
                if !known {
                    report.failed.push(format!("{described}: still present"));
                }
            }
        } else {
            tokio::time::sleep(PASS_BACKOFF * pass).await;
        }
    }
    Ok(report)
}

/// The run's resources according to the journal and the engine's labels, in
/// deletion order: containers, then networks, then volumes, as each kind pins
/// the next.
async fn remaining(
    provisioner: Provisioner<'_>,
    keep: &(dyn Fn(&str) -> bool + Sync),
) -> EngineResult<Vec<(ResourceKind, String)>> {
    let mut targets: Vec<(ResourceKind, String)> = provisioner
        .journal
        .live_resources(provisioner.run)?
        .into_iter()
        .filter(|r| !keep(&r.purpose))
        .map(|r| (r.kind, r.name))
        .collect();
    for found in provisioner
        .runtime
        .owned_resources(provisioner.journal.install_id())
        .await?
    {
        let of_this_run = found
            .labels
            .get(LABEL_RUN)
            .is_some_and(|r| r == provisioner.run.as_str());
        let purpose = found
            .labels
            .get(lifeboat_core::ownership::LABEL_PURPOSE)
            .map_or("", String::as_str);
        let target = (found.kind, found.name.clone());
        if of_this_run && !keep(purpose) && !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets.sort_by_key(|t| t.0);
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeRuntime;
    use lifeboat_core::runtime::CaptureSource;

    fn journal(dir: &std::path::Path) -> Journal {
        let journal = Journal::open(dir, &"inst".parse().unwrap()).unwrap();
        journal
            .create_run(&"run-a".parse().unwrap(), "p", "{}")
            .unwrap();
        journal
    }

    #[tokio::test]
    async fn a_resource_without_our_labels_is_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let journal = journal(dir.path());
        let run: RunId = "run-a".parse().unwrap();
        let runtime = FakeRuntime::default();
        // A production volume whose name collides with a journaled name.
        runtime.add_volume("lifeboat-run-a-data", Default::default());
        journal
            .record_resource(
                &run,
                ResourceKind::Volume,
                "lifeboat-run-a-data",
                "data",
                ResourceStatus::Intended,
            )
            .unwrap();
        // And one that carries another installation's labels.
        runtime.add_volume("foreign", labels(&"other".parse().unwrap(), &run, "data"));
        journal
            .record_resource(
                &run,
                ResourceKind::Volume,
                "foreign",
                "data",
                ResourceStatus::Created,
            )
            .unwrap();
        let provisioner = Provisioner {
            runtime: &runtime,
            journal: &journal,
            run: &run,
        };
        let report = cleanup_run(provisioner, &|_| false).await.unwrap();
        assert!(report.removed.is_empty());
        assert_eq!(report.refused.len(), 2);
        assert_eq!(runtime.volume_names(), ["foreign", "lifeboat-run-a-data"]);
        assert!(!report.is_complete());
    }

    #[tokio::test]
    async fn cleanup_is_idempotent_and_sweeps_unjournaled_resources() {
        let dir = tempfile::tempdir().unwrap();
        let journal = journal(dir.path());
        let run: RunId = "run-a".parse().unwrap();
        let runtime = FakeRuntime::default();
        let provisioner = Provisioner {
            runtime: &runtime,
            journal: &journal,
            run: &run,
        };
        provisioner.volume("snap-0").await.unwrap();
        provisioner.network("baseline-net").await.unwrap();
        runtime.add_volume(
            "created-but-not-journaled",
            labels(journal.install_id(), &run, "x"),
        );
        let first = cleanup_run(provisioner, &|p| p.starts_with("snap-"))
            .await
            .unwrap();
        assert_eq!(first.removed.len(), 2, "{first:?}");
        assert_eq!(runtime.volume_names(), ["lifeboat-run-a-snap-0"]);
        cleanup_run(provisioner, &|_| false).await.unwrap();
        let again = cleanup_run(provisioner, &|_| false).await.unwrap();
        assert_eq!(again, CleanupReport::default());
        assert!(runtime.volume_names().is_empty());
        assert!(journal.live_resources(&run).unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn one_cleanup_converges_when_a_creation_lands_late() {
        // Regression (found end to end): after SIGKILL, a container finished
        // being created while cleanup ran, and held the volumes.
        let dir = tempfile::tempdir().unwrap();
        let journal = journal(dir.path());
        let run: RunId = "run-a".parse().unwrap();
        let runtime = FakeRuntime::default();
        let provisioner = Provisioner {
            runtime: &runtime,
            journal: &journal,
            run: &run,
        };
        let volume = provisioner.volume("data").await.unwrap();
        let late = provisioner.name("late");
        journal
            .record_resource(
                &run,
                ResourceKind::Container,
                &late,
                "late",
                ResourceStatus::Intended,
            )
            .unwrap();
        runtime.state().in_flight = Some(ContainerSpec {
            name: late,
            labels: labels(journal.install_id(), &run, "late"),
            volumes: vec![lifeboat_core::runtime::VolumeMount {
                volume,
                target: "/data".into(),
                ..Default::default()
            }],
            ..ContainerSpec::default()
        });
        let report = cleanup_run(provisioner, &|_| false).await.unwrap();
        assert!(report.is_complete(), "{report:?}");
        assert!(runtime.volume_names().is_empty());
        assert!(runtime.state().containers.is_empty());
    }

    #[tokio::test]
    async fn intent_is_journaled_even_when_creation_fails() {
        let dir = tempfile::tempdir().unwrap();
        let journal = journal(dir.path());
        let run: RunId = "run-a".parse().unwrap();
        let runtime = FakeRuntime {
            fail_creates: true,
            ..FakeRuntime::default()
        };
        let provisioner = Provisioner {
            runtime: &runtime,
            journal: &journal,
            run: &run,
        };
        assert!(provisioner.volume("v").await.is_err());
        let live = journal.live_resources(&run).unwrap();
        assert_eq!(live[0].status, ResourceStatus::Intended);
    }

    #[tokio::test]
    async fn host_mounts_cannot_be_combined_with_networking() {
        let dir = tempfile::tempdir().unwrap();
        let journal = journal(dir.path());
        let run: RunId = "run-a".parse().unwrap();
        let runtime = FakeRuntime::default();
        let provisioner = Provisioner {
            runtime: &runtime,
            journal: &journal,
            run: &run,
        };
        let spec = ContainerSpec {
            capture_sources: vec![CaptureSource {
                host_path: "/srv/data".into(),
                target: "/src".into(),
            }],
            network: Some("n".into()),
            ..ContainerSpec::default()
        };
        assert!(matches!(
            provisioner.container("x", spec).await,
            Err(EngineError::Blocked(_))
        ));
        assert!(journal.live_resources(&run).unwrap().is_empty());
    }
}
