//! `runs`, `report` and `cleanup`.

use std::path::Path;

use lifeboat_core::report::RunReport;
use lifeboat_engine::orchestrator::REPORT_FILE;
use lifeboat_engine::provision::CleanupReport;
use lifeboat_journal::{Journal, JournalError};
use lifeboat_report::{render_html, render_junit, render_terminal};

use super::check::parse_run;
use crate::args::{Format, Global};
use crate::context;
use crate::error::{CliError, EXIT_INTERNAL};
use crate::ui::Ui;

fn encode(ui: &Ui, value: &impl serde::Serialize) -> Result<(), CliError> {
    ui.json_value(value)
        .map_err(|e| CliError::io("cannot encode JSON", e))
}

pub(super) fn list(global: &Global, ui: &Ui, limit: u32) -> Result<u8, CliError> {
    let journal = context::journal(global)?;
    let runs = journal.runs(limit)?;
    if ui.json {
        encode(ui, &runs)?;
    } else if runs.is_empty() {
        ui.out("No runs yet. Start one with `lifeboat check`.");
    } else {
        for run in runs {
            let orphaned = !run.state.is_terminal() && journal.is_orphaned(&run.run_id)?;
            let note = if orphaned { "  (not running)" } else { "" };
            ui.out(&format!(
                "{}  {:<19} {:<12} {}{note}",
                run.run_id,
                run.state.as_str(),
                run.verdict.as_deref().unwrap_or("-"),
                run.project
            ));
        }
    }
    Ok(0)
}

pub(super) fn show(global: &Global, ui: &Ui, run: &str) -> Result<u8, CliError> {
    let journal = context::journal(global)?;
    let run = parse_run(run)?;
    let record = journal.run(&run)?;
    let events = journal.events(&run)?;
    let live: Vec<String> = journal
        .live_resources(&run)?
        .into_iter()
        .map(|r| format!("{} {}", r.kind.as_str(), r.name))
        .collect();
    if ui.json {
        encode(
            ui,
            &serde_json::json!({ "run": record, "events": events, "remaining_resources": live }),
        )?;
        return Ok(0);
    }
    ui.out(&format!(
        "Run      {}\nProject  {}\nState    {}\nVerdict  {}\nMessage  {}\nCreated  {}",
        record.run_id,
        record.project,
        record.state,
        record.verdict.as_deref().unwrap_or("-"),
        lifeboat_report::printable(record.message.as_deref().unwrap_or("-")),
        record.created_at
    ));
    ui.out("\nTimeline");
    for event in events {
        ui.out(&format!(
            "  {}  {:<19} {}",
            event.at,
            event.state,
            lifeboat_report::printable(&event.detail)
        ));
    }
    if !live.is_empty() {
        ui.out("\nResources not yet removed");
        for item in live {
            ui.out(&format!("  {item}"));
        }
    }
    Ok(0)
}

pub(super) async fn cancel(global: &Global, ui: &Ui, run: &str) -> Result<u8, CliError> {
    let run = parse_run(run)?;
    let engine = context::engine(global, *ui).await?;
    if engine.journal.run(&run)?.state.is_terminal() {
        ui.out(&format!("Run {run} has already finished."));
        return Ok(0);
    }
    match engine.cancel(&run).await? {
        None => {
            ui.out(&format!(
                "Cancellation requested. The process running {run} will stop and clean up."
            ));
            Ok(0)
        }
        Some(report) => print_cleanup(ui, &[(run.to_string(), report)]),
    }
}

fn print_cleanup(ui: &Ui, reports: &[(String, CleanupReport)]) -> Result<u8, CliError> {
    let complete = reports.iter().all(|(_, r)| r.is_complete());
    if ui.json {
        let rows: Vec<_> = reports
            .iter()
            .map(|(run, report)| serde_json::json!({ "run": run, "cleanup": report }))
            .collect();
        encode(ui, &rows)?;
    } else {
        for (run, report) in reports {
            ui.out(&format!(
                "{run}: removed {} resources",
                report.removed.len()
            ));
            for item in &report.refused {
                ui.out(&format!("  left alone (ownership not proven): {item}"));
            }
            for item in &report.failed {
                ui.out(&format!("  failed: {}", lifeboat_report::printable(item)));
            }
        }
    }
    Ok(if complete { 0 } else { EXIT_INTERNAL })
}

pub(super) async fn cleanup(
    global: &Global,
    ui: &Ui,
    run: Option<&str>,
    all: bool,
) -> Result<u8, CliError> {
    let engine = context::engine(global, *ui).await?;
    engine.reconcile()?;
    let targets = match (run, all) {
        (Some(run), _) => vec![parse_run(run)?],
        _ => engine
            .journal
            .runs(10_000)?
            .into_iter()
            .map(|r| r.run_id)
            .collect(),
    };
    let mut reports = Vec::new();
    for run in targets {
        match engine.cleanup(&run).await {
            Ok(report) => {
                if !all || report != CleanupReport::default() {
                    reports.push((run.to_string(), report));
                }
            }
            // `--all` skips runs that are executing right now.
            Err(lifeboat_engine::EngineError::Journal(JournalError::Locked { .. })) if all => {
                ui.note(&format!("skipping {run}: it is running"));
            }
            Err(error) => return Err(error.into()),
        }
    }
    if reports.is_empty() && !ui.json {
        ui.out("Nothing to clean up.");
        return Ok(0);
    }
    print_cleanup(ui, &reports)
}

fn load_report(journal: &Journal, run: Option<&str>) -> Result<RunReport, CliError> {
    let run = match run {
        Some(run) => parse_run(run)?,
        None => {
            journal
                .runs(1)?
                .into_iter()
                .next()
                .ok_or_else(|| CliError::usage("there are no runs yet", "Run `lifeboat check`."))?
                .run_id
        }
    };
    journal.run(&run)?;
    let path = journal.run_dir(&run)?.join(REPORT_FILE);
    let bytes = std::fs::read(&path).map_err(|e| {
        CliError::usage(
            format!("run {run} has no report ({e})"),
            "The run may still be executing or may have been interrupted: see `lifeboat runs show`.",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| CliError::io("the report is unreadable", e))
}

pub(super) fn report(
    global: &Global,
    ui: &Ui,
    run: Option<&str>,
    format: Format,
    output: Option<&Path>,
) -> Result<u8, CliError> {
    let journal = context::journal(global)?;
    let report = load_report(&journal, run)?;
    let format = if ui.json && format == Format::Terminal {
        Format::Json
    } else {
        format
    };
    let content = match format {
        Format::Terminal => {
            let style = if output.is_some() {
                lifeboat_report::Style::Plain
            } else {
                ui.style
            };
            render_terminal(&report, style)
        }
        Format::Json => serde_json::to_string_pretty(&report)
            .map_err(|e| CliError::io("cannot encode JSON", e))?,
        Format::Summary => serde_json::to_string_pretty(&lifeboat_report::digest(&report))
            .map_err(|e| CliError::io("cannot encode JSON", e))?,
        Format::Html => render_html(&report),
        Format::Junit => render_junit(&report),
    };
    match output {
        Some(path) => {
            std::fs::write(path, content)
                .map_err(|e| CliError::io(&format!("cannot write {}", path.display()), e))?;
            ui.note(&format!("wrote {}", path.display()));
        }
        None => ui.out(&content),
    }
    Ok(0)
}
