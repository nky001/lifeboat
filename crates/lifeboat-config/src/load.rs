//! Loading and cross-field validation.

use std::collections::BTreeSet;
use std::path::Path;

use lifeboat_core::image::ImageRef;
use lifeboat_core::secret::is_sensitive_name;

use crate::{Config, ConfigError, SCHEMA_VERSION};

/// Reads and validates a configuration file.
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_owned(),
        source,
    })?;
    parse(&text)
}

/// Parses and validates configuration text.
pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let config: Config = toml::from_str(text)?;
    if config.version != SCHEMA_VERSION {
        return Err(ConfigError::Version {
            found: config.version,
            supported: SCHEMA_VERSION,
        });
    }
    let problems = validate(&config);
    if problems.is_empty() {
        Ok(config)
    } else {
        Err(ConfigError::Invalid(problems))
    }
}

fn validate(config: &Config) -> Vec<String> {
    let mut problems = Vec::new();

    for (service, image) in &config.candidate.images {
        if ImageRef::parse(image).is_err() {
            problems.push(format!(
                "candidate.images.{service}: {image:?} is not an image reference"
            ));
        }
        if config.rehearsal.exclude_services.contains(service) {
            problems.push(format!(
                "service {service:?} has a candidate image but is also excluded"
            ));
        }
    }
    for (name, image) in [
        ("helper", &config.images.helper),
        ("probe", &config.images.probe),
    ] {
        if ImageRef::parse(image).is_err() {
            problems.push(format!(
                "images.{name}: {image:?} is not an image reference"
            ));
        }
    }
    for (service, environment) in &config.candidate.environment {
        for name in environment.keys().filter(|n| is_sensitive_name(n)) {
            problems.push(format!(
                "candidate.environment.{service}.{name} looks like a credential; use \
                 candidate.environment_from_host so it is not stored in this file"
            ));
        }
    }
    for mount in &config.rehearsal.skip_mounts {
        if !is_scoped_path(mount) {
            problems.push(format!(
                "rehearsal.skip_mounts: {mount:?} must be `service:/absolute/path`"
            ));
        }
    }
    for prefix in config.files.protected.iter().chain(&config.files.ignored) {
        if !is_scoped_path(prefix) {
            problems.push(format!(
                "files: {prefix:?} must be `service:/absolute/path`"
            ));
        }
    }
    if !(1..=3600).contains(&config.snapshot.lock_wait_timeout_secs) {
        problems.push("snapshot.lock_wait_timeout_secs must be between 1 and 3600".into());
    }
    if !(10..=86_400).contains(&config.rehearsal.startup_timeout_secs) {
        problems.push("rehearsal.startup_timeout_secs must be between 10 and 86400".into());
    }
    if config.rehearsal.stability_window_secs > 3600 {
        problems.push("rehearsal.stability_window_secs must be at most 3600".into());
    }
    if config.resources.memory_mb_per_service < 64 {
        problems.push("resources.memory_mb_per_service must be at least 64".into());
    }
    if !(config.resources.cpus_per_service > 0.0 && config.resources.cpus_per_service <= 256.0) {
        problems.push("resources.cpus_per_service must be between 0 and 256".into());
    }
    if config.resources.pids_per_service < 32 {
        problems.push("resources.pids_per_service must be at least 32".into());
    }
    for (name, ratio) in [
        ("startup_ratio", config.performance.startup_ratio),
        ("memory_ratio", config.performance.memory_ratio),
        ("latency_ratio", config.performance.latency_ratio),
    ] {
        if !(ratio.is_finite() && ratio >= 1.0) {
            problems.push(format!("performance.{name} must be at least 1.0"));
        }
    }
    if config.reporting.log_lines > 5000 {
        problems.push("reporting.log_lines must be at most 5000".into());
    }

    let mut ids = BTreeSet::new();
    for check in &config.checks.http {
        if let Err(error) = check.validate() {
            problems.push(error.to_string());
        }
        if !ids.insert(("http", check.id.as_str())) {
            problems.push(format!("duplicate http check id {:?}", check.id));
        }
        for name in check.headers.keys() {
            if name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("cookie") {
                problems.push(format!(
                    "check {:?}: put the {name} header in headers_from_env",
                    check.id
                ));
            }
        }
    }
    for check in &config.checks.sql {
        if let Err(error) = check.validate() {
            problems.push(error.to_string());
        }
        if !ids.insert(("sql", check.id.as_str())) {
            problems.push(format!("duplicate sql check id {:?}", check.id));
        }
    }
    problems
}

fn is_scoped_path(value: &str) -> bool {
    value.split_once(':').is_some_and(|(service, path)| {
        !service.is_empty() && path.starts_with('/') && !path.split('/').any(|c| c == "..")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Consistency, TEMPLATE};

    #[test]
    fn minimal_file_gets_safe_defaults() {
        let config = parse("version = 1").unwrap();
        assert_eq!(config.snapshot.require, Consistency::BestEffort);
        assert!(config.rehearsal.exclude_services.is_empty());
        assert!(!config.rehearsal.keep_on_failure);
    }

    #[test]
    fn shipped_template_is_valid() {
        parse(TEMPLATE).unwrap();
    }

    #[test]
    fn documented_example_configurations_are_valid() {
        parse(include_str!("../../../examples/paperless/lifeboat.toml")).unwrap();
        parse(include_str!(
            "../../../tests/e2e/fixtures/stack/lifeboat.toml"
        ))
        .unwrap();
    }

    #[test]
    fn audit_lifeboats_own_images_are_pinned_by_digest() {
        let images = parse("version = 1").unwrap().images;
        for image in [images.helper, images.probe] {
            let reference = lifeboat_core::image::ImageRef::parse(&image).unwrap();
            let digest = reference.digest.unwrap_or_default();
            assert_eq!(digest.len(), "sha256:".len() + 64, "{image}");
        }
    }

    #[test]
    fn a_lock_wait_without_an_end_is_rejected() {
        for bad in [0, 3601] {
            let text = format!("version = 1\n[snapshot]\nlock_wait_timeout_secs = {bad}");
            assert!(parse(&text).is_err(), "{bad}");
        }
    }

    #[test]
    fn missing_or_foreign_version_is_rejected() {
        assert!(matches!(
            parse(""),
            Err(ConfigError::Version { found: 0, .. })
        ));
        assert!(matches!(
            parse("version = 2"),
            Err(ConfigError::Version { .. })
        ));
    }

    #[test]
    fn misspelled_keys_are_errors_at_every_level() {
        for text in [
            "version = 1\n[rehearsal]\nexclude_service = []",
            "version = 1\n[isolation]\nallow_network = true",
            "version = 1\n[[checks.http]]\nid='a'\nservice='s'\nport=1\npath='/'\nmandatroy=false",
        ] {
            assert!(matches!(parse(text), Err(ConfigError::Syntax(_))), "{text}");
        }
    }

    #[test]
    fn credentials_cannot_be_written_into_the_file() {
        let error = parse(
            "version = 1\n[candidate.environment.app]\nSECRET_KEY = 'abc'\n\
             [[checks.http]]\nid='a'\nservice='app'\nport=80\npath='/'\n\
             headers = { Authorization = 'Token x' }",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("environment_from_host"), "{error}");
        assert!(error.contains("headers_from_env"), "{error}");
    }

    #[test]
    fn all_problems_are_reported_together() {
        let error = parse(
            "version = 1\n[rehearsal]\nstartup_timeout_secs = 1\nskip_mounts = ['nope']\n\
             [resources]\nmemory_mb_per_service = 1",
        );
        let Err(ConfigError::Invalid(problems)) = error else {
            panic!("expected Invalid");
        };
        assert_eq!(problems.len(), 3, "{problems:?}");
    }
}
