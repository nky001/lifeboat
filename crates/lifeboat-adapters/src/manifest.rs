//! The manifest schema.

use lifeboat_core::checks::{DatabasePolicy, FilePolicy, HttpCheck, SqlCheck};
use lifeboat_core::version::Version;
use serde::Deserialize;

use crate::AdapterError;

const SCHEMA: u32 = 1;

/// How much an adapter has been validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Maturity {
    /// Not yet validated against representative deployments.
    Experimental,
    /// Validated; see the adapter's documentation.
    Validated,
}

/// An intermediate-version requirement.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpgradePath {
    /// Applies when the candidate is at least this version.
    pub candidate_at_least: String,
    /// The current version must be at least this.
    pub current_at_least: String,
    /// Explanation.
    pub message: String,
    /// Vendor documentation.
    pub reference: String,
}

/// A variable a candidate version needs.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredEnv {
    /// Applies when the candidate is at least this version.
    pub candidate_at_least: String,
    /// Variable name.
    pub name: String,
    /// Values that do not count as set.
    #[serde(default)]
    pub reject: Vec<String>,
    /// Explanation.
    pub message: String,
    /// Vendor documentation.
    pub reference: String,
}

/// A minimum PostgreSQL major version.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostgresMinimum {
    /// Applies when the candidate is at least this version.
    pub candidate_at_least: String,
    /// Minimum major version.
    pub major: u64,
    /// Explanation.
    pub message: String,
    /// Vendor documentation.
    pub reference: String,
}

/// One adapter.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Schema version.
    pub schema: u32,
    /// Unique ID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Validation status.
    pub maturity: Maturity,
    /// Image repositories that identify the application.
    pub repositories: Vec<String>,
    /// Log substrings that indicate a fatal error.
    #[serde(default)]
    pub fatal_log_patterns: Vec<String>,
    /// Intermediate-version requirements.
    #[serde(default)]
    pub upgrade_paths: Vec<UpgradePath>,
    /// Required variables.
    #[serde(default)]
    pub required_env: Vec<RequiredEnv>,
    /// PostgreSQL requirements.
    #[serde(default)]
    pub postgres_minimum: Vec<PostgresMinimum>,
    /// HTTP checks; `service = "@"` means the matched service.
    #[serde(default)]
    pub http: Vec<HttpCheck>,
    /// SQL checks; `service = "@database"` means its database.
    #[serde(default)]
    pub sql: Vec<SqlCheck>,
    /// Database policy.
    #[serde(default)]
    pub database: DatabasePolicy,
    /// File policy; prefixes may start with `@:`.
    #[serde(default)]
    pub files: FilePolicy,
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(text: &str, origin: &str) -> Result<Self, AdapterError> {
        let invalid = |reason: String| AdapterError::Invalid {
            origin: origin.to_owned(),
            reason,
        };
        let manifest: Self = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
        if manifest.schema != SCHEMA {
            return Err(invalid(format!("unsupported schema {}", manifest.schema)));
        }
        if manifest.repositories.is_empty() {
            return Err(invalid("`repositories` must not be empty".into()));
        }
        for check in &manifest.http {
            check.validate().map_err(|e| invalid(e.to_string()))?;
            // A third-party manifest must never be able to read host secrets or
            // send state-changing requests.
            if !check.headers_from_env.is_empty() || check.allow_state_changing {
                return Err(invalid(format!(
                    "check {:?}: adapters may not use headers_from_env or state-changing \
                     requests; define such checks in lifeboat.toml",
                    check.id
                )));
            }
        }
        for check in &manifest.sql {
            check.validate().map_err(|e| invalid(e.to_string()))?;
        }
        let versions = manifest
            .upgrade_paths
            .iter()
            .flat_map(|r| [&r.candidate_at_least, &r.current_at_least])
            .chain(manifest.required_env.iter().map(|r| &r.candidate_at_least))
            .chain(
                manifest
                    .postgres_minimum
                    .iter()
                    .map(|r| &r.candidate_at_least),
            );
        for version in versions {
            if Version::parse(version).is_none() {
                return Err(invalid(format!("{version:?} is not a version")));
            }
        }
        Ok(manifest)
    }
}
