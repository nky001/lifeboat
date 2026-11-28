//! Dependency ordering.

use std::collections::{BTreeMap, BTreeSet};

use super::Service;

/// The dependency graph cannot be ordered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("dependency cycle or missing dependency among services: {}", .0.join(", "))]
pub struct DependencyCycle(pub Vec<String>);

/// Returns service names so that every service follows its dependencies.
///
/// The order is deterministic: ties are broken alphabetically. A dependency on a
/// service that does not exist is reported the same way as a cycle.
pub fn startup_order(services: &BTreeMap<String, Service>) -> Result<Vec<String>, DependencyCycle> {
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let mut order = Vec::with_capacity(services.len());
    while order.len() < services.len() {
        let ready: Vec<&str> = services
            .values()
            .filter(|s| !placed.contains(s.name.as_str()))
            .filter(|s| {
                s.depends_on
                    .iter()
                    .all(|d| placed.contains(d.service.as_str()))
            })
            .map(|s| s.name.as_str())
            .collect();
        if ready.is_empty() {
            return Err(DependencyCycle(
                services
                    .keys()
                    .filter(|n| !placed.contains(n.as_str()))
                    .cloned()
                    .collect(),
            ));
        }
        for name in ready {
            placed.insert(name);
            order.push(name.to_owned());
        }
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deployment::{Dependency, DependencyCondition};

    fn services(edges: &[(&str, &[&str])]) -> BTreeMap<String, Service> {
        edges
            .iter()
            .map(|(name, deps)| {
                let service = Service {
                    name: (*name).to_owned(),
                    depends_on: deps
                        .iter()
                        .map(|d| Dependency {
                            service: (*d).to_owned(),
                            condition: DependencyCondition::Started,
                        })
                        .collect(),
                    ..Service::default()
                };
                ((*name).to_owned(), service)
            })
            .collect()
    }

    #[test]
    fn dependencies_start_first() {
        let order = startup_order(&services(&[
            ("web", &["db", "cache"]),
            ("db", &[]),
            ("cache", &[]),
            ("worker", &["web"]),
        ]))
        .unwrap();
        assert_eq!(order, ["cache", "db", "web", "worker"]);
    }

    #[test]
    fn cycles_and_dangling_edges_are_errors() {
        let cycle = startup_order(&services(&[("a", &["b"]), ("b", &["a"])]));
        assert_eq!(cycle, Err(DependencyCycle(vec!["a".into(), "b".into()])));
        assert!(startup_order(&services(&[("a", &["ghost"])])).is_err());
    }
}
