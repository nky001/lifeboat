//! The standalone HTML report.
//!
//! One file, no scripts, no external requests: it opens offline, can be attached
//! to a ticket, and a Content-Security-Policy forbids anything an injected value
//! might try even if escaping were ever bypassed. Expandable sections use
//! `<details>`.

use std::collections::BTreeSet;
use std::fmt::{Result, Write};

use lifeboat_core::evidence::{CheckResult, CheckStatus, Observation};
use lifeboat_core::report::{RollbackStatus, RunReport};
use lifeboat_core::verdict::{Finding, Verdict};

use crate::text::{duration, escape};

const STYLE: &str = r"
:root{--bg:#fbfbfa;--fg:#1c1e21;--muted:#5b616b;--line:#d9dce1;--panel:#f1f2f4;
--pass:#116b34;--fail:#a4161a;--warn:#7a4d00}
@media (prefers-color-scheme:dark){:root{--bg:#121417;--fg:#e6e8eb;--muted:#9aa2ad;
--line:#2c3138;--panel:#1b1e23;--pass:#5fd38a;--fail:#ff8a8a;--warn:#f0bd5c}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);
font:15px/1.55 system-ui,-apple-system,'Segoe UI',sans-serif}
main{max-width:62rem;margin:0 auto;padding:2rem 1rem 4rem}
h1{font-size:1.25rem;margin:0}h2{font-size:1.05rem;margin:2.5rem 0 .75rem;
padding-bottom:.3rem;border-bottom:1px solid var(--line)}
.muted{color:var(--muted)}
.verdict{border-left:.4rem solid;padding:.75rem 1rem;margin:1.25rem 0;background:var(--panel)}
.verdict strong{font-size:1.6rem;letter-spacing:.02em}
.PASS{border-color:var(--pass)}.PASS strong,.passed{color:var(--pass)}
.FAIL{border-color:var(--fail)}.FAIL strong,.failed{color:var(--fail)}
.INCONCLUSIVE,.BLOCKED{border-color:var(--warn)}
.INCONCLUSIVE strong,.BLOCKED strong,.unavailable{color:var(--warn)}
.CANCELLED{border-color:var(--muted)}
.scroll{overflow-x:auto}
table{border-collapse:collapse;width:100%}
th,td{text-align:left;vertical-align:top;padding:.35rem .75rem .35rem 0;
border-bottom:1px solid var(--line)}
th{font-weight:600}
code,pre{font-family:ui-monospace,Consolas,monospace;font-size:.85em}
code{overflow-wrap:anywhere}
pre{background:var(--panel);padding:.75rem;overflow:auto;max-height:24rem;
white-space:pre-wrap;overflow-wrap:anywhere}
.finding{margin:0 0 1rem;padding-left:.8rem;border-left:3px solid var(--line)}
.finding.blocking{border-color:var(--fail)}
.finding p{margin:.2rem 0;overflow-wrap:anywhere}
summary{cursor:pointer;padding:.3rem 0;font-weight:600}
summary:focus-visible{outline:2px solid currentColor}
";

/// Renders the whole report.
pub fn render_html(report: &RunReport) -> String {
    let mut out = String::with_capacity(32 * 1024);
    // Writing to a String cannot fail.
    let _ = write_document(&mut out, report);
    out
}

fn write_document(w: &mut String, r: &RunReport) -> Result {
    write!(
        w,
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
         style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <title>{} · {} · Lifeboat</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n",
        r.verdict,
        escape(&r.project),
    )?;
    write!(
        w,
        "<h1>Upgrade rehearsal: {}</h1>\n<p class=\"muted\">Run <code>{}</code> · {} to {}</p>\n\
         <div class=\"verdict {}\"><strong>{}</strong><p>{}</p></div>\n",
        escape(&r.project),
        escape(&r.run_id),
        escape(&r.started_at),
        escape(&r.finished_at),
        r.verdict,
        r.verdict,
        escape(&r.summary),
    )?;

    versions(w, r)?;
    upgrade(w, r)?;
    rollback(w, r)?;
    findings(w, r)?;
    coverage(w, r)?;
    environment(w, r)?;
    comparison(w, r)?;
    performance(w, r)?;
    next_actions(w, r)?;
    logs(w, r)?;
    audit(w, r)?;

    write!(
        w,
        "<p class=\"muted\">Lifeboat {} · report format {}. A pass means the listed checks \
         passed; it is not a guarantee that the upgrade is safe.</p>\n</main>\n</body>\n</html>\n",
        escape(&r.lifeboat_version),
        escape(&r.schema_version),
    )
}

fn table_start(w: &mut String, headers: &[&str]) -> Result {
    w.write_str("<div class=\"scroll\"><table><thead><tr>")?;
    for header in headers {
        write!(w, "<th scope=\"col\">{header}</th>")?;
    }
    w.write_str("</tr></thead><tbody>\n")
}

fn table_end(w: &mut String) -> Result {
    w.write_str("</tbody></table></div>\n")
}

fn bullet_list<'a>(w: &mut String, items: impl IntoIterator<Item = &'a String>) -> Result {
    w.write_str("<ul>")?;
    for item in items {
        write!(w, "<li>{}</li>", escape(item))?;
    }
    w.write_str("</ul>\n")
}

fn versions(w: &mut String, r: &RunReport) -> Result {
    w.write_str("<h2>Versions</h2>\n")?;
    table_start(w, &["Service", "Current", "Candidate"])?;
    for s in &r.services {
        let marker = if s.changed() { " (changed)" } else { "" };
        writeln!(
            w,
            "<tr><td>{}{marker}</td><td><code>{}</code><br><code class=\"muted\">{}</code></td>\
             <td><code>{}</code><br><code class=\"muted\">{}</code></td></tr>",
            escape(&s.service),
            escape(&s.current),
            escape(&s.current_id),
            escape(&s.candidate),
            escape(&s.candidate_id),
        )?;
    }
    table_end(w)
}

fn upgrade(w: &mut String, r: &RunReport) -> Result {
    let Some(upgrade) = &r.upgrade else {
        return Ok(());
    };
    let measured = |ms: Option<u64>| ms.map_or_else(|| "not reached".into(), duration);
    write!(
        w,
        "<h2>Database upgrade</h2>\n<p>Service <code>{}</code> was moved by export and restore: \
         {} database(s), {} table(s), {} row(s) after the move.</p>\n",
        escape(&upgrade.service),
        upgrade.databases,
        upgrade.tables,
        upgrade.rows,
    )?;
    table_start(w, &["Step", "Time", "Measured on"])?;
    for (step, time, place) in [
        (
            "Export",
            duration(upgrade.export_ms),
            "production, while running",
        ),
        ("Restore", measured(upgrade.restore_ms), "the copy"),
        ("Application ready", measured(upgrade.start_ms), "the copy"),
    ] {
        writeln!(w, "<tr><td>{step}</td><td>{time}</td><td>{place}</td></tr>")?;
    }
    table_end(w)?;
    w.write_str(if upgrade.script_written {
        "<p>The upgrade script was written next to this report.</p>\n"
    } else {
        "<p>No upgrade script: only a passing rehearsal writes one.</p>\n"
    })
}

fn rollback(w: &mut String, r: &RunReport) -> Result {
    let Some(rollback) = &r.rollback else {
        return Ok(());
    };
    let (class, label) = match rollback.status {
        RollbackStatus::Safe => ("passed", "SAFE"),
        RollbackStatus::Unsafe => ("failed", "UNSAFE"),
        RollbackStatus::Unverified => ("unavailable", "UNVERIFIED"),
        RollbackStatus::NotApplicable => ("muted", "NOT APPLICABLE"),
    };
    let required = if rollback.required { " (required)" } else { "" };
    write!(
        w,
        "<h2>Rollback</h2>\n<p>Could the current versions be put back after this upgrade? \
         <strong class=\"{class}\">{label}</strong>{required}</p>\n<p>{}</p>\n",
        escape(&rollback.summary),
    )
}

fn finding(w: &mut String, f: &Finding) -> Result {
    let class = if f.blocking { " blocking" } else { "" };
    writeln!(
        w,
        "<div class=\"finding{class}\"><p><strong>{}</strong> · {}<br>{}</p><p>{}</p></div>",
        f.kind.title(),
        f.category.title(),
        escape(&f.title),
        escape(&f.evidence),
    )
}

fn findings(w: &mut String, r: &RunReport) -> Result {
    w.write_str("<h2>Blocking findings</h2>\n")?;
    let mut any = false;
    for f in r.findings.iter().filter(|f| f.blocking) {
        any = true;
        finding(w, f)?;
    }
    if !any {
        let text = match r.verdict {
            Verdict::Pass => "None.",
            _ => "No blocking finding was recorded; see the summary above.",
        };
        writeln!(w, "<p>{text}</p>")?;
    }
    if r.findings.iter().any(|f| !f.blocking) {
        w.write_str("<h2>For review (does not affect the verdict)</h2>\n")?;
        for f in r.findings.iter().filter(|f| !f.blocking) {
            finding(w, f)?;
        }
    }
    Ok(())
}

fn coverage(w: &mut String, r: &RunReport) -> Result {
    w.write_str("<h2>Verification coverage</h2>\n")?;
    if !r.coverage.categories.is_empty() {
        table_start(w, &["Layer", "Evaluated", "Mandatory", "Unavailable"])?;
        for c in &r.coverage.categories {
            writeln!(
                w,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                c.category.title(),
                c.evaluated,
                c.mandatory,
                c.unavailable
            )?;
        }
        table_end(w)?;
    }
    if !r.coverage.not_verified.is_empty() {
        w.write_str("<p><strong>Not verified</strong></p>\n")?;
        bullet_list(w, &r.coverage.not_verified)?;
    }
    Ok(())
}

fn environment(w: &mut String, r: &RunReport) -> Result {
    w.write_str("<h2>Environment and baseline</h2>\n")?;
    writeln!(
        w,
        "<p>Docker Engine {} on {}, {} execution. Snapshot consistency: <strong>{}</strong>.</p>",
        escape(&r.environment.engine_version),
        escape(&r.environment.architecture),
        escape(&r.environment.strategy),
        escape(&r.consistency.classification),
    )?;
    bullet_list(w, &r.consistency.reasons)?;
    if !r.isolation.is_empty() {
        w.write_str("<p>Isolation verified before any workload started:</p>\n")?;
        bullet_list(w, &r.isolation)?;
    }
    if !r.adapters.is_empty() {
        w.write_str("<p>Adapters:</p>\n")?;
        bullet_list(w, &r.adapters)?;
    }
    Ok(())
}

fn status_cell(check: Option<&CheckResult>) -> String {
    match check {
        None => "<td class=\"muted\">not run</td>".into(),
        Some(c) => {
            let (class, label) = match c.status {
                CheckStatus::Passed => ("passed", "passed"),
                CheckStatus::Failed => ("failed", "failed"),
                CheckStatus::Unavailable => ("unavailable", "unavailable"),
            };
            format!(
                "<td><span class=\"{class}\">{label}</span><br><span class=\"muted\">{}</span></td>",
                escape(&c.detail)
            )
        }
    }
}

fn comparison(w: &mut String, r: &RunReport) -> Result {
    if r.baseline.is_none() && r.candidate.is_none() {
        return Ok(());
    }
    let empty = Observation::default();
    let baseline = r.baseline.as_ref().unwrap_or(&empty);
    let candidate = r.candidate.as_ref().unwrap_or(&empty);
    let ids: BTreeSet<&str> = baseline
        .checks
        .iter()
        .chain(&candidate.checks)
        .map(|c| c.id.as_str())
        .collect();
    writeln!(
        w,
        "<h2>Checks</h2>\n<details><summary>All {} checks, current against candidate</summary>",
        ids.len()
    )?;
    table_start(w, &["Check", "Current", "Candidate"])?;
    for id in ids {
        let (before, after) = (baseline.check(id), candidate.check(id));
        let title = after.or(before).map_or(id, |c| c.title.as_str());
        writeln!(
            w,
            "<tr><td>{}<br><code class=\"muted\">{}</code></td>{}{}</tr>",
            escape(title),
            escape(id),
            status_cell(before),
            status_cell(after)
        )?;
    }
    table_end(w)?;
    w.write_str("</details>\n")?;

    for (service, before) in &baseline.databases {
        let Some(after) = candidate.databases.get(service) else {
            continue;
        };
        writeln!(
            w,
            "<details><summary>Row counts in {}</summary>",
            escape(service)
        )?;
        table_start(w, &["Table", "Current", "Candidate"])?;
        let tables: BTreeSet<&String> = before.tables.keys().chain(after.tables.keys()).collect();
        for table in tables {
            let rows = |s: Option<u64>| s.map_or_else(|| "absent".into(), |n| n.to_string());
            writeln!(
                w,
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                escape(table),
                rows(before.tables.get(table).map(|t| t.rows)),
                rows(after.tables.get(table).map(|t| t.rows)),
            )?;
        }
        table_end(w)?;
        w.write_str("</details>\n")?;
    }
    Ok(())
}

fn performance(w: &mut String, r: &RunReport) -> Result {
    let (Some(baseline), Some(candidate)) = (&r.baseline, &r.candidate) else {
        return Ok(());
    };
    w.write_str(
        "<h2>Performance</h2>\n<p class=\"muted\">Uncontrolled samples on a shared host. \
         Useful for spotting large changes, not for benchmarking.</p>\n",
    )?;
    table_start(w, &["Measurement", "Current", "Candidate"])?;
    let value =
        |v: Option<u64>, unit: &str| v.map_or_else(|| "n/a".into(), |n| format!("{n} {unit}"));
    writeln!(
        w,
        "<tr><td>Startup (one sample)</td><td>{}</td><td>{}</td></tr>",
        value(baseline.metrics.startup_ms, "ms"),
        value(candidate.metrics.startup_ms, "ms")
    )?;
    for (service, bytes) in &candidate.metrics.memory_bytes {
        writeln!(
            w,
            "<tr><td>Memory of {} (one sample)</td><td>{}</td><td>{}</td></tr>",
            escape(service),
            value(
                baseline.metrics.memory_bytes.get(service).map(|b| b >> 20),
                "MiB"
            ),
            value(Some(bytes >> 20), "MiB")
        )?;
    }
    for (check, latency) in &candidate.metrics.latency_ms {
        writeln!(
            w,
            "<tr><td>Median latency of <code>{}</code></td><td>{}</td><td>{}</td></tr>",
            escape(check),
            value(baseline.metrics.latency_ms.get(check).copied(), "ms"),
            value(Some(*latency), "ms")
        )?;
    }
    table_end(w)
}

fn next_actions(w: &mut String, r: &RunReport) -> Result {
    w.write_str("<h2>Recommended next actions</h2>\n<ul>\n")?;
    let general = match r.verdict {
        Verdict::Pass => {
            "Back up production and verify the backup before upgrading; this run does not \
             replace a backup."
        }
        Verdict::Fail => {
            "Do not upgrade production. Resolve the blocking findings and rehearse again."
        }
        Verdict::Inconclusive => {
            "Resolve what prevented a conclusion, then rehearse again before deciding."
        }
        Verdict::Blocked => "Fix the cause given in the summary, then run again.",
        Verdict::Cancelled => "Run the rehearsal again.",
    };
    writeln!(w, "<li>{general}</li>")?;
    let specific: BTreeSet<&str> = r
        .findings
        .iter()
        .filter_map(|f| f.remediation.as_deref())
        .chain(r.preflight.iter().map(|i| i.remediation.as_str()))
        .collect();
    for action in specific {
        writeln!(w, "<li>{}</li>", escape(action))?;
    }
    w.write_str("</ul>\n")
}

fn logs(w: &mut String, r: &RunReport) -> Result {
    let sides = [("current", &r.baseline), ("candidate", &r.candidate)];
    if sides
        .iter()
        .all(|(_, o)| o.as_ref().is_none_or(|o| o.logs.is_empty()))
    {
        return Ok(());
    }
    w.write_str(
        "<h2>Logs</h2>\n<p class=\"muted\">Known secrets are redacted. Logs can still contain \
         personal data from your application; review before sharing.</p>\n",
    )?;
    for (label, observation) in sides {
        for (service, log) in observation.iter().flat_map(|o| &o.logs) {
            writeln!(
                w,
                "<details><summary>{} ({label})</summary><pre>{}</pre></details>",
                escape(service),
                escape(log)
            )?;
        }
    }
    Ok(())
}

fn audit(w: &mut String, r: &RunReport) -> Result {
    w.write_str("<h2>Production access and timeline</h2>\n")?;
    w.write_str("<details><summary>Every operation against production</summary>")?;
    bullet_list(w, &r.production_access)?;
    w.write_str("</details>\n<details><summary>Timeline</summary>")?;
    table_start(w, &["Time", "State", "Detail"])?;
    for entry in &r.timeline {
        writeln!(
            w,
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(&entry.at),
            escape(&entry.state),
            escape(&entry.detail)
        )?;
    }
    table_end(w)?;
    w.write_str("</details>\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::hostile_report;

    #[test]
    fn injected_markup_is_inert() {
        let html = render_html(&hostile_report());
        assert!(!html.contains("<script"), "unescaped markup");
        assert!(!html.contains('\u{1b}'));
        assert!(!html.contains('\u{0}'));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn works_offline_with_no_external_references_or_scripts() {
        let mut report = hostile_report();
        report.project = "p".into();
        let html = render_html(&report);
        for forbidden in ["src=", "href=", "url(", "@import", "<link", "onload="] {
            assert!(!html.contains(forbidden), "{forbidden}");
        }
        assert!(html.contains("default-src 'none'"));
    }
}
