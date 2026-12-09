//! `lifeboat.toml`: schema, loading and validation.
//!
//! The schema is strict. An unknown key is an error, because a misspelled safety
//! or verification setting that is silently ignored is worse than a failed load.

mod error;
mod load;
mod schema;
mod template;

pub use error::ConfigError;
pub use load::{load, parse};
pub use schema::{
    AdapterConfig, CandidateConfig, Config, Consistency, DeploymentConfig, ImagesConfig,
    PerformanceConfig, RehearsalConfig, ReportFormat, ReportingConfig, ResourceConfig,
    RollbackMode, ServiceOverride, SnapshotConfig, Strategy,
};
pub use template::TEMPLATE;

/// The configuration format version this build understands.
pub const SCHEMA_VERSION: u32 = 1;

/// Default configuration file name.
pub const FILE_NAME: &str = "lifeboat.toml";
