//! Applying adapters to a deployment.

use std::collections::{BTreeMap, BTreeSet};

use lifeboat_core::checks::VerificationPlan;
use lifeboat_core::deployment::{Deployment, Service, ServiceRole};
use lifeboat_core::evidence::Category;
use lifeboat_core::image::ImageRef;
use lifeboat_core::verdict::{Finding, FindingKind};
use lifeboat_core::version::Version;

use crate::{AdapterError, Manifest, Registry};

/// An adapter applied to a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterMatch {
    /// Adapter ID.
    pub adapter: String,
    /// Matched service.
    pub service: String,
    /// Whether the adapter has been validated.
    pub validated: bool,
}

/// What the adapters contribute to a run.
#[derive(Debug, Clone, Default)]
pub struct Resolution {
    /// Applied adapters.
    pub matches: Vec<AdapterMatch>,
    /// Contributed checks and policies.
    pub plan: VerificationPlan,
    /// Vendor-documented requirements the proposed upgrade appears to miss.
    /// These are advisory; only the rehearsal produces observed evidence.
    pub advisories: Vec<Finding>,
}

/// Matches adapters to services and evaluates their documented requirements.
///
/// `enable` forces adapters on; each must still find a service by repository.
pub fn resolve(
    registry: &Registry,
    deployment: &Deployment,
    candidate_images: &BTreeMap<String, ImageRef>,
    candidate_env_names: &BTreeMap<String, BTreeSet<String>>,
    excluded: &BTreeSet<String>,
    auto_detect: bool,
    enable: &[String],
) -> Result<Resolution, AdapterError> {
    for id in enable {
        if registry.get(id).is_none() {
            return Err(AdapterError::Unknown(id.clone()));
        }
    }
    let mut out = Resolution::default();
    for (_, manifest) in registry.iter() {
        if !auto_detect && !enable.contains(&manifest.id) {
            continue;
        }
        for service in deployment
            .services
            .values()
            .filter(|s| !excluded.contains(&s.name))
        {
            let identified = service.image.as_ref().is_some_and(|image| {
                manifest
                    .repositories
                    .iter()
                    .any(|r| r == image.normalized_repository())
            });
            // One application often runs several services from one image
            // (web, worker, scheduler). Adapters attach to the one that serves
            // HTTP or, failing that, the first by name.
            if identified && !out.matches.iter().any(|m| m.adapter == manifest.id) {
                let primary = primary_service(deployment, manifest, excluded).unwrap_or(service);
                apply(
                    &mut out,
                    manifest,
                    deployment,
                    primary,
                    candidate_images.get(&primary.name),
                    candidate_env_names.get(&primary.name),
                );
            }
        }
    }
    Ok(out)
}

fn primary_service<'a>(
    deployment: &'a Deployment,
    manifest: &Manifest,
    excluded: &BTreeSet<String>,
) -> Option<&'a Service> {
    let matching = || {
        deployment.services.values().filter(|s| {
            !excluded.contains(&s.name)
                && s.image.as_ref().is_some_and(|i| {
                    manifest
                        .repositories
                        .iter()
                        .any(|r| r == i.normalized_repository())
                })
        })
    };
    let ports: BTreeSet<u16> = manifest.http.iter().map(|c| c.port).collect();
    matching()
        .find(|s| s.ports.iter().any(|p| ports.contains(&p.target)))
        .or_else(|| matching().next())
}

/// The database a service talks to: its PostgreSQL dependency, or the only
/// PostgreSQL service in the deployment.
fn database_of<'a>(deployment: &'a Deployment, service: &Service) -> Option<&'a str> {
    let dependency = service.depends_on.iter().find_map(|d| {
        deployment
            .services
            .get(&d.service)
            .filter(|s| s.role == ServiceRole::Postgres)
    });
    if let Some(found) = dependency {
        return Some(&found.name);
    }
    let mut all = deployment.postgres_services();
    match (all.next(), all.next()) {
        (Some(only), None) => Some(&only.name),
        _ => None,
    }
}

fn apply(
    out: &mut Resolution,
    manifest: &Manifest,
    deployment: &Deployment,
    service: &Service,
    candidate: Option<&ImageRef>,
    candidate_env: Option<&BTreeSet<String>>,
) {
    out.matches.push(AdapterMatch {
        adapter: manifest.id.clone(),
        service: service.name.clone(),
        validated: manifest.maturity == crate::Maturity::Validated,
    });

    out.plan
        .fatal_log_patterns
        .entry(service.name.clone())
        .or_default()
        .extend(manifest.fatal_log_patterns.iter().cloned());

    for check in &manifest.http {
        let mut check = check.clone();
        if check.service == "@" {
            check.service.clone_from(&service.name);
        }
        out.plan.http.push(check);
    }
    let database = database_of(deployment, service);
    for check in &manifest.sql {
        // Without a PostgreSQL service (for example SQLite) the database checks
        // do not apply; coverage reporting makes that visible.
        if let Some(database) = database {
            let mut check = check.clone();
            if check.service == "@database" {
                database.clone_into(&mut check.service);
            }
            out.plan.sql.push(check);
        }
    }
    if database.is_some() {
        out.plan
            .database
            .protected_tables
            .extend(manifest.database.protected_tables.iter().cloned());
    }
    let expand = |prefix: &String| match prefix.strip_prefix("@:") {
        Some(rest) => format!("{}:{rest}", service.name),
        None => prefix.clone(),
    };
    out.plan
        .files
        .protected
        .extend(manifest.files.protected.iter().map(expand));
    out.plan
        .files
        .ignored
        .extend(manifest.files.ignored.iter().map(expand));

    if let Some(candidate) = candidate {
        advisories(out, manifest, deployment, service, candidate, candidate_env);
    }
}

fn advisory(title: String, evidence: String, reference: &str) -> Finding {
    Finding {
        kind: FindingKind::DocumentedRequirement,
        category: Category::Application,
        blocking: false,
        title,
        evidence,
        remediation: Some(format!("See {reference}")),
    }
}

fn advisories(
    out: &mut Resolution,
    manifest: &Manifest,
    deployment: &Deployment,
    service: &Service,
    candidate: &ImageRef,
    candidate_env: Option<&BTreeSet<String>>,
) {
    let current = service.image.as_ref().and_then(ImageRef::version);
    let Some(target) = candidate.version() else {
        if !manifest.upgrade_paths.is_empty() || !manifest.required_env.is_empty() {
            out.advisories.push(advisory(
                format!("{}: candidate version is unknown", manifest.name),
                format!(
                    "The tag of {candidate} encodes no version, so version-specific \
                     requirements were not evaluated."
                ),
                "your image's release notes",
            ));
        }
        return;
    };
    let applies = |threshold: &str| Version::parse(threshold).is_some_and(|t| target >= t);

    for rule in &manifest.upgrade_paths {
        // A requirement already satisfied by the current major line is skipped.
        if !applies(&rule.candidate_at_least) {
            continue;
        }
        let required = Version::parse(&rule.current_at_least);
        let met = match (current, required) {
            (Some(current), Some(required)) => current >= required,
            _ => false,
        };
        if !met {
            let found = current.map_or_else(|| "unknown".to_owned(), |v| v.to_string());
            out.advisories.push(advisory(
                format!("{}: documented upgrade path", manifest.name),
                format!(
                    "{} Current version: {found}; candidate: {target}.",
                    rule.message
                ),
                &rule.reference,
            ));
        }
    }
    for rule in &manifest.required_env {
        if !applies(&rule.candidate_at_least) {
            continue;
        }
        let configured = service
            .env(&rule.name)
            .is_some_and(|v| !v.trim().is_empty() && !rule.reject.iter().any(|r| r == v));
        let file_variant = service.env(&format!("{}_FILE", rule.name)).is_some();
        let supplied = candidate_env.is_some_and(|names| names.contains(&rule.name));
        if !configured && !file_variant && !supplied {
            out.advisories.push(advisory(
                format!("{}: {} appears to be missing", manifest.name, rule.name),
                rule.message.clone(),
                &rule.reference,
            ));
        }
    }
    for rule in &manifest.postgres_minimum {
        let database = database_of(deployment, service)
            .and_then(|name| deployment.services.get(name))
            .and_then(|s| s.image.as_ref())
            .and_then(ImageRef::version);
        if applies(&rule.candidate_at_least) && database.is_some_and(|v| v.major < rule.major) {
            out.advisories.push(advisory(
                format!("{}: PostgreSQL {}+ required", manifest.name, rule.major),
                rule.message.clone(),
                &rule.reference,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lifeboat_core::deployment::EnvVar;
    use lifeboat_core::secret::Secret;

    fn deployment(app_image: &str, secret: Option<&str>) -> Deployment {
        let app = Service {
            name: "web".into(),
            image: Some(ImageRef::parse(app_image).unwrap()),
            environment: secret
                .map(|v| EnvVar {
                    name: "PAPERLESS_SECRET_KEY".into(),
                    value: Secret::new(v),
                })
                .into_iter()
                .collect(),
            ..Service::default()
        };
        let db = Service {
            name: "db".into(),
            image: Some(ImageRef::parse("postgres:16").unwrap()),
            role: ServiceRole::Postgres,
            ..Service::default()
        };
        Deployment {
            services: [("web".to_owned(), app), ("db".to_owned(), db)].into(),
            ..Deployment::default()
        }
    }

    fn run(d: &Deployment, candidate: &str) -> Resolution {
        let candidates = BTreeMap::from([("web".to_owned(), ImageRef::parse(candidate).unwrap())]);
        resolve(
            &Registry::builtin().unwrap(),
            d,
            &candidates,
            &BTreeMap::new(),
            &BTreeSet::new(),
            true,
            &[],
        )
        .unwrap()
    }

    const IMAGE: &str = "ghcr.io/paperless-ngx/paperless-ngx";

    #[test]
    fn immich_mount_markers_are_not_application_data() {
        // Found rehearsing real Immich: it rewrites a `.immich` timestamp file in
        // each media folder on every start, which failed a protected folder on a
        // supported upgrade.
        let server = Service {
            name: "immich-server".into(),
            image: Some(ImageRef::parse("ghcr.io/immich-app/immich-server:v1.131.3").unwrap()),
            ..Service::default()
        };
        let deployment = Deployment {
            services: [("immich-server".to_owned(), server)].into(),
            ..Deployment::default()
        };
        let resolved = resolve(
            &Registry::builtin().unwrap(),
            &deployment,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            true,
            &[],
        )
        .unwrap();
        // Both media locations Immich has used.
        for marker in [
            "immich-server:/usr/src/app/upload/upload/.immich",
            "immich-server:/data/upload/.immich",
        ] {
            assert!(
                resolved.plan.files.ignored.iter().any(|i| i == marker),
                "{marker} is not ignored"
            );
        }
        assert!(
            resolved
                .plan
                .files
                .ignored
                .iter()
                .all(|i| i.ends_with("/.immich"))
        );
    }

    #[test]
    fn placeholders_resolve_to_real_services() {
        let r = run(
            &deployment(&format!("{IMAGE}:2.20.15"), Some("k")),
            &format!("{IMAGE}:3.5.1"),
        );
        assert_eq!(r.matches.len(), 1);
        assert!(r.plan.http.iter().all(|c| c.service == "web"));
        assert!(r.plan.sql.iter().all(|c| c.service == "db"));
        assert!(r.plan.files.protected[0].starts_with("web:/"));
        assert!(r.advisories.is_empty(), "{:?}", r.advisories);
    }

    #[test]
    fn flags_documented_v3_requirements() {
        let r = run(
            &deployment(&format!("{IMAGE}:2.14.0"), None),
            &format!("{IMAGE}:3.0.2"),
        );
        assert_eq!(r.advisories.len(), 2, "{:?}", r.advisories);
        assert!(r.advisories.iter().all(|f| !f.blocking));
    }

    #[test]
    fn placeholder_secret_does_not_count_as_set() {
        let r = run(
            &deployment(&format!("{IMAGE}:2.20.15"), Some("change-me")),
            &format!("{IMAGE}:3.0.2"),
        );
        assert_eq!(r.advisories.len(), 1);
    }

    #[test]
    fn minor_upgrades_trigger_nothing() {
        let r = run(
            &deployment(&format!("{IMAGE}:2.14.0"), None),
            &format!("{IMAGE}:2.15.0"),
        );
        assert!(r.advisories.is_empty());
    }
}
