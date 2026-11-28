use std::path::PathBuf;

/// Why a configuration could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("cannot read configuration {path}: {source}")]
    Read {
        /// File path.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// The file is not valid TOML or does not match the schema.
    #[error("invalid configuration: {0}")]
    Syntax(#[from] toml::de::Error),
    /// The file uses another schema version.
    #[error(
        "unsupported configuration version {found}; this build understands version {supported}"
    )]
    Version {
        /// Version in the file.
        found: u32,
        /// Supported version.
        supported: u32,
    },
    /// The values are inconsistent or unsafe. Every problem is listed.
    #[error("invalid configuration:\n  - {}", .0.join("\n  - "))]
    Invalid(Vec<String>),
}
