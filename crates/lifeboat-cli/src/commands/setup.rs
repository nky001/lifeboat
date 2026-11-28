//! `init`, `doctor`, `completions`, `adapters`, `config`.

use std::io::Write;

use clap::CommandFactory;
use lifeboat_config::{FILE_NAME, TEMPLATE};
use lifeboat_core::runtime::ContainerRuntime;
use lifeboat_discovery::ComposeCli;
use lifeboat_engine::plan::MIN_ENGINE_MAJOR;

use super::onboarding;
use crate::args::{Cli, Global};
use crate::context;
use crate::error::{CliError, EXIT_BLOCKED};
use crate::ui::Ui;

pub(super) async fn init(global: &Global, ui: &Ui, force: bool) -> Result<u8, CliError> {
    let path = global.config.clone().unwrap_or_else(|| FILE_NAME.into());
    if !force && path.exists() {
        return Err(already_exists(&path));
    }
    let found = onboarding::look_around(ui).await;
    let content = match &found {
        Some(found) => onboarding::customize(TEMPLATE, found),
        None => TEMPLATE.to_owned(),
    };
    // Never write a file that Lifeboat itself would reject.
    lifeboat_config::parse(&content)?;

    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if force {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let mut file = options.open(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            already_exists(&path)
        } else {
            CliError::io(&format!("cannot write {}", path.display()), e)
        }
    })?;
    file.write_all(content.as_bytes())
        .map_err(|e| CliError::io("cannot write the configuration", e))?;
    ui.out(&format!("Wrote {}", path.display()));
    let example = found
        .as_ref()
        .and_then(|f| f.services.first())
        .map_or("<service>", |(name, _)| name.as_str());
    ui.note(&format!(
        "Next:\n  1. lifeboat doctor\n  2. lifeboat plan --candidate {example}=<new image>\n  \
         3. lifeboat check --candidate {example}=<new image>"
    ));
    Ok(0)
}

fn already_exists(path: &std::path::Path) -> CliError {
    CliError::usage(
        format!("{} already exists", path.display()),
        "Edit it, or pass --force to replace it.",
    )
}

#[derive(serde::Serialize)]
struct Probe {
    name: &'static str,
    ok: bool,
    detail: String,
}

pub(super) async fn doctor(global: &Global, ui: &Ui) -> Result<u8, CliError> {
    let mut probes = Vec::new();
    let mut add = |name, ok, detail: String| probes.push(Probe { name, ok, detail });

    match ComposeCli::default().version().await {
        Ok(version) => add("docker compose", true, version),
        Err(error) => add("docker compose", false, error.to_string()),
    }
    match context::runtime().await {
        Ok(runtime) => match runtime.engine_info().await {
            Ok(info) => {
                let major: Option<u64> =
                    info.version.split('.').next().and_then(|v| v.parse().ok());
                add("docker engine", true, format!("{} reachable", info.version));
                add(
                    "isolated networks",
                    major.is_some_and(|m| m >= MIN_ENGINE_MAJOR),
                    format!("requires Docker Engine {MIN_ENGINE_MAJOR}.0 or newer"),
                );
                add(
                    "linux engine",
                    info.os == "linux" && matches!(info.architecture.as_str(), "amd64" | "arm64"),
                    format!("{}/{}", info.os, info.architecture),
                );
                add(
                    "capacity",
                    true,
                    format!("{} CPUs, {} MiB memory", info.cpus, info.memory_bytes >> 20),
                );
            }
            Err(error) => add("docker engine", false, error.to_string()),
        },
        Err(error) => add("docker engine", false, error.message),
    }
    match context::journal(global) {
        Ok(_) => add(
            "state directory",
            true,
            context::state_dir(global)?.display().to_string(),
        ),
        Err(error) => add("state directory", false, error.message),
    }
    add(
        "platform",
        cfg!(target_os = "linux"),
        if cfg!(target_os = "linux") {
            "linux".into()
        } else {
            "only Linux hosts are supported".into()
        },
    );
    match context::load_config(global.config.as_deref()) {
        Ok(loaded) => add(
            "configuration",
            true,
            loaded
                .path
                .map_or_else(|| "none (defaults)".into(), |p| p.display().to_string()),
        ),
        Err(error) => add("configuration", false, error.message),
    }

    let healthy = probes.iter().all(|p| p.ok);
    if ui.json {
        ui.json_value(&serde_json::json!({ "healthy": healthy, "checks": probes }))
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
    } else {
        for probe in &probes {
            let mark = if probe.ok { "ok  " } else { "FAIL" };
            ui.out(&format!("{mark}  {:<18} {}", probe.name, probe.detail));
        }
        ui.note("Network isolation is verified again, actively, at the start of every run.");
    }
    Ok(if healthy { 0 } else { EXIT_BLOCKED })
}

pub(super) fn completions(shell: clap_complete::Shell) -> Result<u8, CliError> {
    let mut command = Cli::command();
    clap_complete::generate(shell, &mut command, "lifeboat", &mut std::io::stdout());
    Ok(0)
}

pub(super) fn adapters(global: &Global, ui: &Ui) -> Result<u8, CliError> {
    let loaded = context::load_config(global.config.as_deref())?;
    let registry = context::registry(&loaded)?;
    let rows: Vec<_> = registry
        .iter()
        .map(|(origin, m)| {
            serde_json::json!({
                "id": m.id,
                "name": m.name,
                "maturity": format!("{:?}", m.maturity).to_lowercase(),
                "source": origin,
                "repositories": m.repositories,
                "http_checks": m.http.len(),
                "sql_checks": m.sql.len(),
            })
        })
        .collect();
    if ui.json {
        ui.json_value(&rows)
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
    } else {
        for (origin, m) in registry.iter() {
            ui.out(&format!(
                "{:<16} {:<13} {} HTTP, {} SQL checks  ({origin})",
                m.id,
                format!("{:?}", m.maturity).to_lowercase(),
                m.http.len(),
                m.sql.len()
            ));
        }
        ui.note("`experimental` adapters are not validated against real deployments yet.");
    }
    Ok(0)
}

pub(super) fn validate_config(global: &Global, ui: &Ui) -> Result<u8, CliError> {
    let loaded = context::load_config(global.config.as_deref())?;
    let Some(path) = loaded.path.clone() else {
        return Err(CliError::usage(
            "no configuration file found",
            "Create one with `lifeboat init`, or pass --config.",
        ));
    };
    context::registry(&loaded)?;
    if ui.json {
        ui.json_value(&serde_json::json!({ "valid": true, "path": path }))
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
    } else {
        ui.out(&format!("{} is valid", path.display()));
    }
    Ok(0)
}
