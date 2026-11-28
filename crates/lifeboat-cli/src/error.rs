//! Errors, each explaining what happened, whether production was affected and what
//! to do next.

use lifeboat_adapters::AdapterError;
use lifeboat_config::ConfigError;
use lifeboat_core::runtime::RuntimeError;
use lifeboat_discovery::DiscoveryError;
use lifeboat_engine::EngineError;
use lifeboat_journal::JournalError;

use crate::ui::Ui;

pub(crate) const EXIT_BLOCKED: u8 = 3;
pub(crate) const EXIT_USAGE: u8 = 64;
pub(crate) const EXIT_INTERNAL: u8 = 70;

/// A failure of the command itself (as opposed to a verification verdict).
#[derive(Debug)]
pub(crate) struct CliError {
    pub(crate) message: String,
    pub(crate) next: String,
    pub(crate) code: u8,
}

impl CliError {
    pub(crate) fn new(code: u8, message: impl Into<String>, next: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            next: next.into(),
            code,
        }
    }

    pub(crate) fn usage(message: impl Into<String>, next: impl Into<String>) -> Self {
        Self::new(EXIT_USAGE, message, next)
    }

    pub(crate) fn io(context: &str, error: impl std::fmt::Display) -> Self {
        Self::new(
            EXIT_INTERNAL,
            format!("{context}: {error}"),
            "Check the path and its permissions.",
        )
    }
}

impl From<ConfigError> for CliError {
    fn from(error: ConfigError) -> Self {
        Self::usage(
            error.to_string(),
            "Fix the file and run `lifeboat config validate`.",
        )
    }
}

impl From<DiscoveryError> for CliError {
    fn from(error: DiscoveryError) -> Self {
        let next = match &error {
            DiscoveryError::NoComposeFile(_) => "Pass --compose <file>.",
            DiscoveryError::ComposeUnavailable(_) => {
                "Install the Docker Compose plugin, then run `lifeboat doctor`."
            }
            DiscoveryError::ComposeRejected(_) => {
                "Check that `docker compose config` succeeds with the same files and environment."
            }
            _ => "Run `lifeboat doctor`.",
        };
        Self::usage(error.to_string(), next)
    }
}

impl From<AdapterError> for CliError {
    fn from(error: AdapterError) -> Self {
        Self::usage(error.to_string(), "Run `lifeboat adapters list`.")
    }
}

impl From<RuntimeError> for CliError {
    fn from(error: RuntimeError) -> Self {
        let next = match &error {
            RuntimeError::Unavailable(_) => {
                "Check that Docker is running and that you may use its socket (see \
                 DOCKER_HOST), then run `lifeboat doctor`."
            }
            _ => "Run `lifeboat doctor` and check the Docker daemon logs.",
        };
        Self::new(EXIT_INTERNAL, error.to_string(), next)
    }
}

impl From<JournalError> for CliError {
    fn from(error: JournalError) -> Self {
        match &error {
            JournalError::Locked { .. } => Self::new(
                EXIT_BLOCKED,
                error.to_string(),
                "Wait for it to finish, or stop it with `lifeboat runs cancel <run>`.",
            ),
            JournalError::ForeignStateDirectory(_) => Self::usage(
                error.to_string(),
                "Use a --state-dir owned by the user running Lifeboat.",
            ),
            JournalError::NotAStateDirectory(_) => Self::usage(
                error.to_string(),
                "Pass --state-dir a new or empty directory used only by Lifeboat.",
            ),
            JournalError::UnknownRun(_) => {
                Self::usage(error.to_string(), "List runs with `lifeboat runs list`.")
            }
            _ => Self::new(
                EXIT_INTERNAL,
                error.to_string(),
                "Check the state directory (--state-dir) and its permissions.",
            ),
        }
    }
}

impl From<EngineError> for CliError {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::Blocked(reason) => Self::new(
                EXIT_BLOCKED,
                reason,
                "Run `lifeboat plan` to see every precondition.",
            ),
            EngineError::Journal(inner) => inner.into(),
            EngineError::Runtime(inner) => inner.into(),
            EngineError::Adapter(inner) => inner.into(),
            other => Self::new(
                EXIT_INTERNAL,
                other.to_string(),
                "Run `lifeboat runs list` and clean up any unfinished run.",
            ),
        }
    }
}

/// Prints an error and returns the exit code.
pub(crate) fn report_error(ui: &Ui, error: &CliError) -> u8 {
    if ui.json {
        let value = serde_json::json!({
            "error": { "message": error.message, "next": error.next, "exit_code": error.code }
        });
        ui.out(&value.to_string());
    }
    // The message may quote output of a container.
    ui.warn(&format!(
        "error: {}",
        lifeboat_report::printable(&error.message)
    ));
    // Lifeboat has no operation that writes to production, whatever failed.
    ui.warn("production: not modified (Lifeboat only ever reads from it)");
    ui.warn(&format!("next: {}", error.next));
    error.code
}
