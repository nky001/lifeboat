//! Collecting evidence from a started environment.

use lifeboat_core::deployment::ServiceRole;
use lifeboat_core::evidence::{Category, CheckResult, CheckStatus, Observation};
use lifeboat_core::runtime::ContainerStatus;
use lifeboat_verify::database::{PostgresTarget, collect_state, run_sql_check};
use lifeboat_verify::files::manifest_from_stream;
use lifeboat_verify::http::run_http_check;
use lifeboat_verify::infrastructure::{ServiceObservation, checks, is_one_shot};

use crate::EngineResult;
use crate::rehearsal::{Context, Environment};

const MAX_LOG_BYTES: usize = 64 * 1024;
/// Log lines scanned for fatal patterns, independent of how many are stored.
const SCAN_LOG_LINES: u32 = 2000;

fn unavailable(
    id: String,
    category: Category,
    title: String,
    mandatory: bool,
    why: &str,
) -> CheckResult {
    CheckResult {
        id,
        category,
        title,
        mandatory,
        status: CheckStatus::Unavailable,
        detail: why.to_owned(),
        measurements: Vec::new(),
    }
}

fn last_lines(text: &str, count: u32) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count as usize);
    lines[start..].join("\n")
}

/// Observes everything the plan asks for. Failures to observe become
/// `Unavailable` evidence; they never abort the run.
pub(crate) async fn observe(
    context: Context<'_>,
    environment: &Environment,
    progress: &(dyn Fn(&str) + Sync),
) -> EngineResult<Observation> {
    let plan = context.plan;
    let runtime = context.provisioner.runtime;
    let side = environment.side;
    let mut out = Observation::default();
    out.metrics.startup_ms = environment.startup_ms;

    progress(&format!("{}: checking containers", side.as_str()));
    for (name, planned) in &plan.services {
        let container = environment.containers.get(name);
        let state = match container {
            Some(container) => runtime.inspect_container(container).await?,
            None => None,
        };
        let log = match container {
            Some(container) => runtime
                .logs(container, SCAN_LOG_LINES, MAX_LOG_BYTES)
                .await
                .unwrap_or_else(|e| format!("(logs unavailable: {e})")),
            None => String::new(),
        };
        let patterns = plan
            .verification
            .fatal_log_patterns
            .get(name)
            .map_or(&[][..], Vec::as_slice);
        let one_shot = is_one_shot(
            plan.services
                .values()
                .flat_map(|s| &s.service.depends_on)
                .filter(|d| &d.service == name)
                .map(|d| d.condition),
        );
        out.checks.extend(checks(&ServiceObservation {
            service: name,
            state: state.as_ref(),
            one_shot,
            startup_error: environment.startup_errors.get(name).map(String::as_str),
            log: &log,
            fatal_patterns: patterns,
        }));
        let kept = plan.config.reporting.log_lines;
        if kept > 0 && !log.is_empty() {
            out.logs.insert(name.clone(), last_lines(&log, kept));
        }
        if let Some(container) = container
            && state
                .as_ref()
                .is_some_and(|s| s.status == ContainerStatus::Running)
            && let Ok(Some(bytes)) = runtime.memory_usage(container).await
        {
            out.metrics.memory_bytes.insert(name.clone(), bytes);
        }
        if planned.service.role == ServiceRole::Postgres {
            database(context, environment, name, &mut out).await;
        }
    }

    for check in &plan.verification.sql {
        let planned = plan.services.get(&check.service);
        match (environment.containers.get(&check.service), planned) {
            (Some(container), Some(planned)) if out.databases.contains_key(&check.service) => {
                let target = PostgresTarget::from_service(&planned.service);
                out.checks
                    .push(run_sql_check(runtime, container, &target, check).await);
            }
            _ => out.checks.push(unavailable(
                format!("sql:{}", check.id),
                Category::Database,
                format!("SQL check {}", check.id),
                check.mandatory,
                "the database was not available",
            )),
        }
    }

    progress(&format!("{}: running HTTP checks", side.as_str()));
    for check in &plan.verification.http {
        // A service that failed to start still gets the request: observing the
        // failure is evidence.
        if environment.containers.contains_key(&check.service) {
            let (result, latency) =
                run_http_check(runtime, &environment.network.probe, check).await;
            if let Some(latency) = latency {
                out.metrics.latency_ms.insert(result.id.clone(), latency);
            }
            out.checks.push(result);
        } else {
            out.checks.push(unavailable(
                format!("http:{}", check.id),
                Category::Application,
                format!(
                    "{} {}:{}{}",
                    check.method.as_str(),
                    check.service,
                    check.port,
                    check.path
                ),
                check.mandatory,
                "the service was never started",
            ));
        }
    }

    progress(&format!("{}: hashing persistent files", side.as_str()));
    for source in &context.snapshot.sources {
        for (service, target, _) in &source.consumers {
            let Some(container) = environment.containers.get(service) else {
                continue;
            };
            if source.single_file {
                continue; // Configuration files are inputs, not application data.
            }
            let key = format!("{service}:{target}");
            let manifest = match runtime.export_path(container, target).await {
                Ok(stream) => manifest_from_stream(stream)
                    .await
                    .map_err(|e| e.to_string()),
                Err(error) => Err(error.to_string()),
            };
            match manifest {
                Ok(manifest) => {
                    out.files.insert(key, manifest);
                }
                Err(error) => out.checks.push(unavailable(
                    format!("files:{key}"),
                    Category::Files,
                    format!("read files of {key}"),
                    true,
                    &error,
                )),
            }
        }
    }

    redact(context, &mut out);
    Ok(out)
}

async fn database(
    context: Context<'_>,
    environment: &Environment,
    service: &str,
    out: &mut Observation,
) {
    let id = format!("db:{service}:readable");
    let title = format!("{service}: every table can be read and counted");
    let Some(planned) = context.plan.services.get(service) else {
        return;
    };
    let result = match environment.containers.get(service) {
        Some(container) => {
            let target = PostgresTarget::from_service(&planned.service);
            collect_state(context.provisioner.runtime, container, &target).await
        }
        None => Err("the database was not started".to_owned()),
    };
    let (status, detail) = match result {
        Ok(state) => {
            let detail = format!(
                "{} tables, {} rows in {}",
                state.tables.len(),
                state.tables.values().map(|t| t.rows).sum::<u64>(),
                PostgresTarget::from_service(&planned.service).database
            );
            out.databases.insert(service.to_owned(), state);
            (CheckStatus::Passed, detail)
        }
        Err(error) => (CheckStatus::Failed, error),
    };
    out.checks.push(CheckResult {
        id,
        category: Category::Database,
        title,
        mandatory: true,
        status,
        detail,
        measurements: Vec::new(),
    });
}

/// Scrubs every free-text field before the evidence is stored.
fn redact(context: Context<'_>, observation: &mut Observation) {
    let redactor = &context.plan.redactor;
    for check in &mut observation.checks {
        check.detail = redactor.redact(&check.detail);
        for measurement in &mut check.measurements {
            if let Some(serde_json::Value::String(text)) = &mut measurement.value {
                *text = redactor.redact(text);
            }
        }
    }
    for log in observation.logs.values_mut() {
        *log = redactor.redact(log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_newest_log_lines() {
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a", 5), "a");
    }
}
