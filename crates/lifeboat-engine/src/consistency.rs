//! Consistency classification.
//!
//! A `pg_dump` is transactionally consistent by itself. That says nothing about
//! whether separately copied files agree with it. Lifeboat never pauses
//! production, so the classification depends on whether writers happened to be
//! running.

use lifeboat_config::Consistency;

/// Facts that determine the classification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureFacts {
    /// PostgreSQL services dumped.
    pub databases: usize,
    /// Volumes and bind mounts copied.
    pub file_sources: usize,
    /// Non-database services whose production containers were running.
    pub active_writers: Vec<String>,
}

/// Classifies a capture and explains why.
pub fn classify(facts: &CaptureFacts) -> (Consistency, Vec<String>) {
    let writers = facts.active_writers.join(", ");
    let (class, reason) = if facts.active_writers.is_empty() {
        (
            Consistency::ApplicationConsistent,
            "no application service of this project was running during capture".to_owned(),
        )
    } else if facts.file_sources > 0 {
        (
            Consistency::BestEffort,
            format!(
                "files were copied while {writers} could write; copied files may not match \
                 each other or the database export"
            ),
        )
    } else if facts.databases <= 1 {
        (
            Consistency::DatabaseConsistent,
            format!(
                "{writers} ran during capture, but the database export is one transaction and \
                 no files were copied"
            ),
        )
    } else {
        (
            Consistency::BestEffort,
            format!(
                "{writers} ran during capture and {} databases were exported at different \
                 moments",
                facts.databases
            ),
        )
    };
    let mut reasons = vec![reason];
    reasons.push(
        "writers outside this Compose project cannot be detected and are assumed absent".into(),
    );
    (class, reasons)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(databases: usize, file_sources: usize, writers: &[&str]) -> CaptureFacts {
        CaptureFacts {
            databases,
            file_sources,
            active_writers: writers.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn classification_matrix() {
        let class = |f| classify(&f).0;
        assert_eq!(class(facts(1, 3, &[])), Consistency::ApplicationConsistent);
        assert_eq!(class(facts(1, 1, &["web"])), Consistency::BestEffort);
        assert_eq!(
            class(facts(1, 0, &["web"])),
            Consistency::DatabaseConsistent
        );
        assert_eq!(class(facts(2, 0, &["web"])), Consistency::BestEffort);
    }

    #[test]
    fn requirement_ordering_is_weakest_first() {
        assert!(Consistency::ApplicationConsistent > Consistency::DatabaseConsistent);
        assert!(Consistency::DatabaseConsistent > Consistency::CrashConsistent);
        assert!(Consistency::BestEffort > Consistency::Unknown);
    }
}
