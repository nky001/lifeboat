//! HTTP evidence.
//!
//! Rehearsal networks have no route from the host, so requests are sent by `curl`
//! in a probe container on the same network. The request is passed as a curl
//! config file on stdin: credentials never appear in a process argument list.

use std::time::Duration;

use lifeboat_core::checks::{HttpCheck, HttpMethod};
use lifeboat_core::evidence::{Category, CheckResult, CheckStatus, Measurement};
use lifeboat_core::runtime::{ContainerRuntime, ExecInput, ExecOutput, ExecRequest};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const REQUEST_TIMEOUT_SECS: u64 = 30;
/// Separates the body from curl's status line.
const MARKER: &str = "\n__lifeboat_status__ ";

/// One response.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// Status code.
    pub status: u16,
    /// Body bytes.
    pub body: Vec<u8>,
    /// Total time in milliseconds.
    pub elapsed_ms: u64,
}

fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn curl_config(check: &HttpCheck) -> String {
    let url = format!("http://{}:{}{}", check.service, check.port, check.path);
    let mut lines = vec![
        format!("url = {}", quote(&url)),
        "silent".into(),
        "show-error".into(),
        "globoff".into(),
        "noproxy = \"*\"".into(),
        format!("max-time = {REQUEST_TIMEOUT_SECS}"),
        format!("max-filesize = {MAX_BODY_BYTES}"),
        format!(
            "write-out = {}",
            quote(&format!("{MARKER}%{{http_code}} %{{time_total}}"))
        ),
    ];
    match check.method {
        HttpMethod::Get => {}
        HttpMethod::Head => lines.push("head".into()),
        HttpMethod::Post => lines.push("request = \"POST\"".into()),
    }
    if let Some(body) = &check.body {
        lines.push(format!("data-raw = {}", quote(body)));
    }
    let plain = check.headers.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let secret = check
        .secret_headers
        .iter()
        .map(|h| (h.name.as_str(), h.value.expose()));
    for (name, value) in plain.chain(secret) {
        lines.push(format!("header = {}", quote(&format!("{name}: {value}"))));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn parse_output(output: &ExecOutput) -> Result<Response, String> {
    if output.exit_code != 0 {
        return Err(format!(
            "request failed (curl exit {}): {}",
            output.exit_code,
            output.stderr_text().trim()
        ));
    }
    if output.truncated {
        return Err("response exceeded the size limit".into());
    }
    let position = output
        .stdout
        .windows(MARKER.len())
        .rposition(|w| w == MARKER.as_bytes())
        .ok_or("curl produced no status line")?;
    let status_line = String::from_utf8_lossy(&output.stdout[position + MARKER.len()..]);
    let mut parts = status_line.split_whitespace();
    let status = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or("unreadable status code")?;
    let seconds: f64 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or("unreadable request time")?;
    Ok(Response {
        status,
        body: output.stdout[..position].to_vec(),
        // Non-negative and bounded by the request timeout.
        elapsed_ms: (seconds * 1000.0).round() as u64,
    })
}

async fn send(
    runtime: &dyn ContainerRuntime,
    probe: &str,
    check: &HttpCheck,
) -> Result<Response, String> {
    let mut request = ExecRequest::new(["curl", "--disable", "--config", "-"]);
    request.stdin = ExecInput::Bytes(curl_config(check).into_bytes());
    request.capture_limit = MAX_BODY_BYTES + 256;
    request.timeout = Duration::from_secs(REQUEST_TIMEOUT_SECS + 15);
    let output = runtime
        .exec(probe, request)
        .await
        .map_err(|e| e.to_string())?;
    parse_output(&output)
}

/// Runs a check `samples` times and returns the result and median latency. Only
/// the first request of a state-changing check is sent.
pub async fn run_http_check(
    runtime: &dyn ContainerRuntime,
    probe: &str,
    check: &HttpCheck,
) -> (CheckResult, Option<u64>) {
    let samples = if check.method == HttpMethod::Post {
        1
    } else {
        check.samples
    };
    let mut responses = Vec::new();
    for _ in 0..samples {
        match send(runtime, probe, check).await {
            Ok(response) => responses.push(Ok(response)),
            Err(error) => {
                responses.push(Err(error));
                break;
            }
        }
    }
    evaluate(check, responses)
}

fn evaluate(
    check: &HttpCheck,
    responses: Vec<Result<Response, String>>,
) -> (CheckResult, Option<u64>) {
    let mut problems = Vec::new();
    let mut latencies = Vec::new();
    let mut measured: Vec<Measurement> = check
        .measure
        .iter()
        .map(|m| Measurement {
            name: m.name.clone(),
            value: None,
            rule: m.rule,
        })
        .collect();
    let mut summary = String::new();

    for (index, response) in responses.into_iter().enumerate() {
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                problems.push(error);
                continue;
            }
        };
        latencies.push(response.elapsed_ms);
        if !check.expect_status.contains(&response.status) {
            problems.push(format!(
                "status {} (expected one of {:?})",
                response.status, check.expect_status
            ));
        }
        if index > 0 {
            continue;
        }
        summary = format!("status {}", response.status);
        if check.expect_json.is_empty() && check.measure.is_empty() {
            continue;
        }
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&response.body) else {
            problems.push("response body is not JSON".into());
            continue;
        };
        for expectation in &check.expect_json {
            match (json.pointer(&expectation.pointer), &expectation.equals) {
                (None, _) => problems.push(format!("field {} is missing", expectation.pointer)),
                (Some(found), Some(wanted)) if found != wanted => problems.push(format!(
                    "field {} does not equal {wanted}",
                    expectation.pointer
                )),
                _ => {}
            }
        }
        for (definition, slot) in check.measure.iter().zip(measured.iter_mut()) {
            // Only scalars are kept: whole objects could carry personal data
            // into the report.
            slot.value = json
                .pointer(&definition.pointer)
                .filter(|v| !v.is_object() && !v.is_array())
                .cloned();
            if slot.value.is_none() {
                problems.push(format!("scalar field {} is missing", definition.pointer));
            }
        }
    }

    problems.dedup();
    latencies.sort_unstable();
    let median = latencies.get(latencies.len() / 2).copied();
    let status = if problems.is_empty() {
        CheckStatus::Passed
    } else {
        CheckStatus::Failed
    };
    let detail = if problems.is_empty() {
        summary
    } else {
        problems.join("; ")
    };
    let result = CheckResult {
        id: format!("http:{}", check.id),
        category: Category::Application,
        title: format!(
            "{} {}:{}{}",
            check.method.as_str(),
            check.service,
            check.port,
            check.path
        ),
        mandatory: check.mandatory,
        status,
        detail,
        measurements: measured,
    };
    (result, median)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lifeboat_core::checks::{JsonMeasure, SecretHeader};
    use lifeboat_core::evidence::CompareRule;
    use lifeboat_core::secret::Secret;

    fn check() -> HttpCheck {
        serde_json::from_value(serde_json::json!({
            "id": "docs", "service": "app", "port": 8000, "path": "/api/documents"
        }))
        .unwrap()
    }

    fn output(stdout: &str) -> ExecOutput {
        ExecOutput {
            stdout: stdout.as_bytes().to_vec(),
            ..ExecOutput::default()
        }
    }

    #[test]
    fn config_escapes_every_quote_and_keeps_secrets_on_stdin() {
        let mut c = check();
        c.secret_headers.push(SecretHeader {
            name: "Authorization".into(),
            value: Secret::new("Token a\"b\\c"),
        });
        let config = curl_config(&c);
        assert!(
            config.contains(r#"header = "Authorization: Token a\"b\\c""#),
            "{config}"
        );
        assert!(config.contains(r#"url = "http://app:8000/api/documents""#));
        // One directive per line: nothing in a value can start a new one.
        assert!(config.lines().all(|l| !l.starts_with('c')));
    }

    #[test]
    fn splits_body_from_status_even_if_body_contains_the_marker() {
        let r = parse_output(&output(
            "x\n__lifeboat_status__ 999 9\n__lifeboat_status__ 200 0.0421",
        ))
        .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.elapsed_ms, 42);
        assert_eq!(r.body, b"x\n__lifeboat_status__ 999 9");
    }

    #[test]
    fn missing_measured_field_fails_the_check() {
        let mut c = check();
        c.measure.push(JsonMeasure {
            name: "count".into(),
            pointer: "/count".into(),
            rule: CompareRule::NotDecreased,
        });
        let ok = Response {
            status: 200,
            body: br#"{"count": 12480, "results": []}"#.to_vec(),
            elapsed_ms: 5,
        };
        let (result, median) = evaluate(&c, vec![Ok(ok)]);
        assert_eq!(result.status, CheckStatus::Passed);
        assert_eq!(result.measurements[0].value, Some(12480.into()));
        assert_eq!(median, Some(5));

        let html = Response {
            status: 200,
            body: b"<html>".to_vec(),
            elapsed_ms: 5,
        };
        let (result, _) = evaluate(&c, vec![Ok(html)]);
        assert_eq!(result.status, CheckStatus::Failed);
        assert_eq!(result.measurements[0].value, None);
    }

    #[test]
    fn one_bad_sample_fails_the_check() {
        let good = Response {
            status: 200,
            body: Vec::new(),
            elapsed_ms: 1,
        };
        let bad = Response {
            status: 502,
            ..good.clone()
        };
        let (result, _) = evaluate(&check(), vec![Ok(good), Ok(bad)]);
        assert_eq!(result.status, CheckStatus::Failed);
        assert!(result.detail.contains("502"));
    }
}
