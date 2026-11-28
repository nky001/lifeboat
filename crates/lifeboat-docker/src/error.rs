use bollard::errors::Error;
use lifeboat_core::runtime::RuntimeError;

fn is_status(error: &Error, status: u16) -> bool {
    matches!(
        error,
        Error::DockerResponseServerError { status_code, .. } if *status_code == status
    )
}

/// Wraps an engine error for the named operation.
pub(crate) fn failed(operation: &'static str) -> impl Fn(Error) -> RuntimeError {
    move |error| match error {
        Error::DockerResponseServerError { message, .. } => {
            RuntimeError::Failed { operation, message }
        }
        other => RuntimeError::Failed {
            operation,
            message: other.to_string(),
        },
    }
}

/// Maps a 404 to `Ok(None)`.
pub(crate) fn optional<T>(
    operation: &'static str,
    result: Result<T, Error>,
) -> Result<Option<T>, RuntimeError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_status(&error, 404) => Ok(None),
        Err(error) => Err(failed(operation)(error)),
    }
}

/// Treats "already gone" as success, which makes removal idempotent.
pub(crate) fn ignore_missing(
    operation: &'static str,
    result: Result<(), Error>,
) -> Result<(), RuntimeError> {
    optional(operation, result).map(drop)
}
