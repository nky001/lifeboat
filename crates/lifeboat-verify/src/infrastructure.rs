//! Container-level evidence.

use lifeboat_core::deployment::DependencyCondition;
use lifeboat_core::evidence::{Category, CheckResult, CheckStatus};
use lifeboat_core::runtime::{ContainerState, ContainerStatus, HealthState};

/// Log lines quoted in a failed readiness check.
const EXCERPT_LINES: usize = 8;

/// How far a container has come towards satisfying its dependents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// Keep waiting.
    Pending,
    /// Ready.
    Ready,
    /// Will not become ready.
    Failed,
}

/// Judges a state. `one_shot` services are expected to exit successfully.
pub fn readiness(state: &ContainerState, one_shot: bool) -> Readiness {
    if state.oom_killed {
        return Readiness::Failed;
    }
    match state.status {
        ContainerStatus::Exited if one_shot && state.exit_code == 0 => Readiness::Ready,
        ContainerStatus::Running if !one_shot => match state.health {
            Some(HealthState::Healthy) | None => Readiness::Ready,
            Some(HealthState::Starting) => Readiness::Pending,
            Some(HealthState::Unhealthy) => Readiness::Failed,
        },
        ContainerStatus::Running | ContainerStatus::Created | ContainerStatus::Restarting => {
            Readiness::Pending
        }
        ContainerStatus::Exited | ContainerStatus::Other => Readiness::Failed,
    }
}

/// True when a service others wait on to *complete* is a one-shot job.
pub fn is_one_shot(conditions: impl IntoIterator<Item = DependencyCondition>) -> bool {
    conditions
        .into_iter()
        .any(|c| c == DependencyCondition::CompletedSuccessfully)
}

/// What was observed about one service after the stability window.
#[derive(Debug, Clone)]
pub struct ServiceObservation<'a> {
    /// Service name.
    pub service: &'a str,
    /// Final state; `None` when the container was never created.
    pub state: Option<&'a ContainerState>,
    /// Expected to exit successfully.
    pub one_shot: bool,
    /// Why it did not become ready in time.
    pub startup_error: Option<&'a str>,
    /// Redacted log tail.
    pub log: &'a str,
    /// Fatal log substrings.
    pub fatal_patterns: &'a [String],
}

fn result(
    id: String,
    title: String,
    mandatory: bool,
    status: CheckStatus,
    detail: String,
) -> CheckResult {
    CheckResult {
        id,
        category: Category::Infrastructure,
        title,
        mandatory,
        status,
        detail,
        measurements: Vec::new(),
    }
}

/// The built-in checks of one service.
pub fn checks(observed: &ServiceObservation<'_>) -> Vec<CheckResult> {
    let service = observed.service;
    let mut out = Vec::new();

    let (status, detail) = match (observed.state, observed.startup_error) {
        (_, Some(error)) => (CheckStatus::Failed, error.to_owned()),
        (None, None) => (CheckStatus::Unavailable, "container was not started".into()),
        (Some(state), None) => match readiness(state, observed.one_shot) {
            Readiness::Ready => (CheckStatus::Passed, describe(state)),
            _ => (CheckStatus::Failed, describe(state)),
        },
    };
    let detail = if status == CheckStatus::Failed {
        with_log_excerpt(detail, observed.log)
    } else {
        detail
    };
    out.push(result(
        format!("infra:{service}:ready"),
        format!("{service} becomes ready and stays ready"),
        true,
        status,
        detail,
    ));

    if let Some(state) = observed.state {
        let stable = state.restart_count == 0 && !state.oom_killed;
        out.push(result(
            format!("infra:{service}:stable"),
            format!("{service} runs without crashes or OOM kills"),
            true,
            if stable {
                CheckStatus::Passed
            } else {
                CheckStatus::Failed
            },
            format!(
                "restarts: {}, killed for memory: {}",
                state.restart_count, state.oom_killed
            ),
        ));
    }

    if !observed.fatal_patterns.is_empty() && observed.state.is_some() {
        let hits: Vec<&str> = observed
            .fatal_patterns
            .iter()
            .filter(|p| observed.log.contains(p.as_str()))
            .map(String::as_str)
            .collect();
        out.push(result(
            format!("infra:{service}:fatal-log"),
            format!("{service} logs no known fatal error"),
            true,
            if hits.is_empty() {
                CheckStatus::Passed
            } else {
                CheckStatus::Failed
            },
            if hits.is_empty() {
                format!(
                    "none of {} known patterns in the collected log tail",
                    observed.fatal_patterns.len()
                )
            } else {
                format!("log contains: {}", hits.join(" | "))
            },
        ));
    }
    out
}

/// Appends the application's last words, so that a startup failure explains
/// itself. Only whole lines are taken: cutting a line could split a secret so
/// that the later redaction no longer recognizes it.
fn with_log_excerpt(detail: String, log: &str) -> String {
    let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return detail;
    }
    let start = lines.len().saturating_sub(EXCERPT_LINES);
    format!(
        "{detail}. Last log lines:
{}",
        lines[start..].join(
            "
"
        )
    )
}

fn describe(state: &ContainerState) -> String {
    let status = match state.status {
        ContainerStatus::Created => "created",
        ContainerStatus::Running => "running",
        ContainerStatus::Restarting => "restarting",
        ContainerStatus::Exited => "exited",
        ContainerStatus::Other => "in an unexpected state",
    };
    let health = match state.health {
        Some(HealthState::Healthy) => ", healthy",
        Some(HealthState::Unhealthy) => ", unhealthy",
        Some(HealthState::Starting) => ", health starting",
        None => "",
    };
    if state.status == ContainerStatus::Exited {
        format!("{status} with code {}", state.exit_code)
    } else {
        format!("{status}{health}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(status: ContainerStatus, exit_code: i64) -> ContainerState {
        ContainerState {
            status,
            exit_code,
            ..ContainerState::default()
        }
    }

    #[test]
    fn exit_zero_is_only_success_for_one_shot_jobs() {
        let exited = state(ContainerStatus::Exited, 0);
        assert_eq!(readiness(&exited, true), Readiness::Ready);
        assert_eq!(readiness(&exited, false), Readiness::Failed);
        assert_eq!(
            readiness(&state(ContainerStatus::Exited, 1), true),
            Readiness::Failed
        );
    }

    #[test]
    fn a_startup_failure_quotes_the_last_log_lines_whole() {
        let exited = state(ContainerStatus::Exited, 1);
        let log = "noise
"
        .repeat(20)
            + "ERRORS:
?: (app.E002) Cannot upgrade from this version.

";
        let observed = ServiceObservation {
            service: "app",
            state: Some(&exited),
            one_shot: false,
            startup_error: Some("stopped with exit code 1"),
            log: &log,
            fatal_patterns: &[],
        };
        let detail = &checks(&observed)[0].detail;
        assert!(detail.starts_with("stopped with exit code 1"), "{detail}");
        assert!(detail.contains("(app.E002) Cannot upgrade"), "{detail}");
        assert_eq!(detail.matches("noise").count(), EXCERPT_LINES - 2);
    }

    #[test]
    fn a_running_container_with_restarts_is_not_stable() {
        let mut running = state(ContainerStatus::Running, 0);
        running.restart_count = 2;
        let observed = ServiceObservation {
            service: "app",
            state: Some(&running),
            one_shot: false,
            startup_error: None,
            log: "boot\nInvalid upgrade path\n",
            fatal_patterns: &["Invalid upgrade path".to_owned()],
        };
        let results = checks(&observed);
        let status = |id: &str| results.iter().find(|c| c.id == id).unwrap().status;
        assert_eq!(status("infra:app:ready"), CheckStatus::Passed);
        assert_eq!(status("infra:app:stable"), CheckStatus::Failed);
        assert_eq!(status("infra:app:fatal-log"), CheckStatus::Failed);
    }
}
