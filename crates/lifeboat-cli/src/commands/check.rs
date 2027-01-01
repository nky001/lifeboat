//! `check` and `runs resume`.

use lifeboat_config::ReportFormat;
use lifeboat_core::ids::RunId;
use lifeboat_engine::orchestrator::{Outcome, new_run_id};
use lifeboat_engine::{COMPOSE_FILE, SCRIPT_FILE};
use lifeboat_journal::Journal;
use lifeboat_report::{render_html, render_junit, render_terminal};
use tokio_util::sync::CancellationToken;

use super::discovery::{plan_json, plan_text};
use crate::args::{Global, Target};
use crate::context::{self, Request};
use crate::error::{CliError, EXIT_BLOCKED};
use crate::ui::Ui;

/// Cancels on Ctrl-C or SIGTERM. A second signal exits at once; the journal then
/// lets `lifeboat cleanup` finish the job.
fn watch_signals(ui: Ui) -> CancellationToken {
    let token = CancellationToken::new();
    let trigger = token.clone();
    tokio::spawn(async move {
        if wait_for_signal().await.is_err() {
            return;
        }
        ui.warn("\ncancelling and cleaning up (press Ctrl-C again to quit immediately)");
        trigger.cancel();
        if wait_for_signal().await.is_ok() {
            ui.warn(
                "quitting without cleaning up. A database export may still be running in \
                 production: run `lifeboat cleanup --all` now (with the same --state-dir) to \
                 stop it and remove leftovers",
            );
            std::process::exit(130);
        }
    });
    token
}

#[cfg(unix)]
async fn wait_for_signal() -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
        _ = hangup.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

/// What `check` and `upgrade` differ in.
pub(super) struct Options<'a> {
    pub(super) yes: bool,
    pub(super) run_id: Option<&'a str>,
    pub(super) upgrade: Option<Upgrade<'a>>,
}

pub(super) struct Upgrade<'a> {
    pub(super) service: &'a str,
    pub(super) output: Option<&'a std::path::Path>,
}

/// Copies the script and its override to where the user asked. Existing files
/// are never replaced: one of them may be a script about to be run.
fn copy_script(from: &std::path::Path, to: &std::path::Path) -> Result<(), CliError> {
    let failed = |path: &std::path::Path, error| {
        CliError::io(&format!("cannot write {}", path.display()), error)
    };
    std::fs::create_dir_all(to).map_err(|e| failed(to, e))?;
    for (name, mode) in [(COMPOSE_FILE, 0o600), (SCRIPT_FILE, 0o700)] {
        let destination = to.join(name);
        let content = std::fs::read(from.join(name)).map_err(|e| failed(&from.join(name), e))?;
        write_new(&destination, &content, mode).map_err(|e| failed(&destination, e))?;
    }
    Ok(())
}

fn write_new(path: &std::path::Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)?.write_all(content)
}

pub(super) async fn check(
    global: &Global,
    ui: &Ui,
    target: &Target,
    options: &Options<'_>,
) -> Result<u8, CliError> {
    // Found now rather than after the rehearsal has already run.
    if let Some(dir) = options.upgrade.as_ref().and_then(|u| u.output)
        && let Some(existing) = [SCRIPT_FILE, COMPOSE_FILE]
            .map(|name| dir.join(name))
            .into_iter()
            .find(|path| path.exists())
    {
        return Err(CliError::usage(
            format!("{} already exists", existing.display()),
            "Remove it, or choose another --output directory.",
        ));
    }
    let loaded = context::load_config(global.config.as_deref())?;
    let formats = loaded.config.reporting.formats.clone();
    let mut request = Request::new(&loaded, target)?;
    request.upgrade = options.upgrade.as_ref().map(|u| u.service.to_owned());
    let engine = context::engine(global, *ui).await?;
    for run in engine.reconcile()? {
        ui.warn(&format!(
            "run {run} was interrupted; resume it with `lifeboat runs resume {run}` or \
             remove it with `lifeboat cleanup {run}`"
        ));
    }
    if let Some(note) = request.select_project(engine.runtime.as_ref()).await? {
        ui.note(&note);
    }
    let plan = request.plan(engine.runtime.as_ref(), loaded).await?;

    if !plan.assessment.is_rehearsable() {
        if ui.json {
            ui.json_value(&serde_json::json!({
                "verdict": "BLOCKED",
                "plan": plan_json(&plan),
            }))
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
        } else {
            ui.out(&plan_text(&plan));
            ui.out("\nBLOCKED  nothing was created and nothing was captured");
        }
        return Ok(EXIT_BLOCKED);
    }

    if !options.yes {
        ui.warn(&plan_text(&plan));
        let question = "\nThis reads production data (pg_dump adds load to the database) and \
                        starts rehearsal containers. Continue?";
        match ui.confirm(question) {
            Some(true) => {}
            Some(false) => {
                ui.warn("aborted; nothing was created");
                return Ok(lifeboat_core::verdict::Verdict::Cancelled.exit_code());
            }
            None => {
                return Err(CliError::usage(
                    "confirmation is required, but there is no interactive terminal",
                    "Review `lifeboat plan`, then pass --yes.",
                ));
            }
        }
    }

    let run = match options.run_id {
        Some(given) => parse_run(given)?,
        None => new_run_id()?,
    };
    ui.note(&format!("run {run}"));
    let stored = serde_json::to_string(&request)
        .map_err(|e| CliError::io("cannot encode the run request", e))?;
    let outcome = engine
        .execute(plan, run, &stored, watch_signals(*ui))
        .await?;
    let code = present(ui, &engine.journal, &outcome, &formats)?;
    if let (Some(script), Some(upgrade)) = (&outcome.script, &options.upgrade) {
        let dir = match upgrade.output {
            Some(output) => {
                copy_script(script, output)?;
                output
            }
            None => script,
        };
        ui.warn(&format!(
            "\nUpgrade script: {}\nRead it, then run it on this host when you are ready: bash {}",
            dir.join(SCRIPT_FILE).display(),
            dir.join(SCRIPT_FILE).display()
        ));
    }
    Ok(code)
}

pub(super) async fn resume(global: &Global, ui: &Ui, run: &str) -> Result<u8, CliError> {
    let run = parse_run(run)?;
    let engine = context::engine(global, *ui).await?;
    engine.reconcile()?;
    let record = engine.journal.run(&run)?;
    let request: Request = serde_json::from_str(&record.request)
        .map_err(|e| CliError::io("the stored run request is unreadable", e))?;
    let loaded = context::load_config(request.config.as_deref())?;
    let formats = loaded.config.reporting.formats.clone();
    let plan = request.plan(engine.runtime.as_ref(), loaded).await?;
    let outcome = engine.resume(plan, run, watch_signals(*ui)).await?;
    present(ui, &engine.journal, &outcome, &formats)
}

pub(super) fn parse_run(value: &str) -> Result<RunId, CliError> {
    value.parse().map_err(|e: lifeboat_core::ids::InvalidId| {
        CliError::usage(e.to_string(), "List runs with `lifeboat runs list`.")
    })
}

/// Reports quote application logs, so only their owner may read them.
fn write_owner_only(path: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(content)
}

fn present(
    ui: &Ui,
    journal: &Journal,
    outcome: &Outcome,
    formats: &[ReportFormat],
) -> Result<u8, CliError> {
    let report = &outcome.report;
    let run: RunId = parse_run(&report.run_id)?;
    let dir = journal.run_dir(&run)?;
    let mut written = vec![dir.join(lifeboat_engine::orchestrator::REPORT_FILE)];
    for format in formats {
        let (name, content) = match format {
            ReportFormat::Json => continue, // Always written by the engine.
            ReportFormat::Html => ("report.html", render_html(report)),
            ReportFormat::Junit => ("junit.xml", render_junit(report)),
        };
        let path = dir.join(name);
        write_owner_only(&path, content.as_bytes())
            .map_err(|e| CliError::io(&format!("cannot write {}", path.display()), e))?;
        written.push(path);
    }

    if ui.json {
        ui.json_value(report)
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
    } else {
        ui.out(&render_terminal(report, ui.style));
    }
    for path in written {
        ui.note(&format!("report: {}", path.display()));
    }
    if outcome.retained {
        ui.warn(&format!(
            "keep_on_failure: rehearsal resources and the snapshot (a copy of production \
             data) were kept. Remove them with `lifeboat cleanup {run}`."
        ));
    }
    if !outcome.cleanup.is_complete() {
        for item in outcome
            .cleanup
            .failed
            .iter()
            .chain(&outcome.cleanup.refused)
        {
            ui.warn(&format!(
                "cleanup incomplete: {}",
                lifeboat_report::printable(item)
            ));
        }
        ui.warn(&format!("retry with `lifeboat cleanup {run}`"));
    }
    Ok(report.verdict.exit_code())
}
