//! `inspect` and `plan`. Both are read-only.

use std::fmt::Write;

use lifeboat_core::deployment::{Deployment, MountKind, startup_order};
use lifeboat_core::policy::Severity;
use lifeboat_engine::Plan;
use lifeboat_engine::plan::resolve_images;

use crate::args::{Global, Target};
use crate::context::{self, Request};
use crate::error::{CliError, EXIT_BLOCKED};
use crate::ui::Ui;

fn mount_text(kind: &MountKind) -> String {
    match kind {
        MountKind::Volume(name) => format!("volume {name}"),
        MountKind::AnonymousVolume => "anonymous volume".into(),
        MountKind::Bind(path) => format!("bind {path}"),
        MountKind::Tmpfs => "tmpfs".into(),
        MountKind::Other(other) => other.clone(),
    }
}

/// A view of the deployment that is safe to print: environment names only.
fn inspection(deployment: &Deployment) -> serde_json::Value {
    let services: Vec<_> = deployment
        .services
        .values()
        .map(|s| {
            serde_json::json!({
                "name": s.name,
                "image": s.image.as_ref().map(ToString::to_string),
                "role": s.role,
                "running": s.running.as_ref().map(|r| r.running),
                "running_image_id": s.running.as_ref().map(|r| r.image_id.clone()),
                "environment_names": s.environment.iter().map(|e| &e.name).collect::<Vec<_>>(),
                "mounts": s.mounts.iter().map(|m| serde_json::json!({
                    "source": mount_text(&m.kind), "target": m.target, "read_only": m.read_only
                })).collect::<Vec<_>>(),
                "depends_on": s.depends_on.iter().map(|d| &d.service).collect::<Vec<_>>(),
                "published_ports": s.ports,
                "has_healthcheck": s.healthcheck.is_some(),
            })
        })
        .collect();
    serde_json::json!({
        "project": deployment.project,
        "compose_files": deployment.compose_files,
        "startup_order": startup_order(&deployment.services).ok(),
        "services": services,
        "unrecognized_settings": deployment.unrecognized,
    })
}

pub(super) async fn inspect(global: &Global, ui: &Ui, target: &Target) -> Result<u8, CliError> {
    let loaded = context::load_config(global.config.as_deref())?;
    let mut request = Request::new(&loaded, target)?;
    let runtime = context::runtime().await?;
    if let Some(note) = request.select_project(runtime.as_ref()).await? {
        ui.note(&note);
    }
    let deployment = request.discover(runtime.as_ref()).await?;
    if ui.json {
        ui.json_value(&inspection(&deployment))
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
        return Ok(0);
    }
    let mut out = format!("Project {}\n", deployment.project);
    for service in deployment.services.values() {
        let state = match &service.running {
            Some(r) if r.running => "running",
            Some(_) => "stopped",
            None => "no container",
        };
        let image = service
            .image
            .as_ref()
            .map_or_else(|| "(build only)".into(), ToString::to_string);
        let _ = writeln!(
            out,
            "\n{}  [{:?}, {state}]\n  image  {image}",
            service.name, service.role
        );
        for mount in &service.mounts {
            let _ = writeln!(
                out,
                "  mount  {} -> {}",
                mount_text(&mount.kind),
                mount.target
            );
        }
        for dependency in &service.depends_on {
            let _ = writeln!(
                out,
                "  needs  {} ({:?})",
                dependency.service, dependency.condition
            );
        }
    }
    for key in &deployment.unrecognized {
        let _ = writeln!(out, "\nNot interpreted: {key}");
    }
    let _ = write!(
        out,
        "\nRuntime dependencies that are not declared in Compose cannot be discovered."
    );
    ui.out(&out);
    Ok(0)
}

/// The human-readable plan, also shown before `check` asks for confirmation.
pub(super) fn plan_text(plan: &Plan) -> String {
    let mut out = format!(
        "Project {}  (Docker Engine {}, {})\n\nServices, in start order\n",
        plan.project, plan.engine.version, plan.engine.architecture
    );
    for name in &plan.order {
        if let Some(s) = plan.services.get(name) {
            let change =
                if s.baseline.reference == s.candidate.reference && s.candidate_env.is_empty() {
                    "unchanged".to_owned()
                } else {
                    format!("-> {}", s.candidate.reference)
                };
            let _ = writeln!(out, "  {name}: {}  {change}", s.baseline.reference);
        }
    }
    out.push_str("\nData\n");
    for database in plan.databases() {
        let _ = writeln!(
            out,
            "  {}: logical export with pg_dump (read-only exec in the production container)",
            database.service.name
        );
    }
    if let Some(upgrade) = &plan.upgrade {
        let _ = writeln!(
            out,
            "  {}: upgraded by restoring that export into empty storage, as the upgrade \
             script will",
            upgrade.service
        );
    }
    for source in &plan.sources {
        let _ = writeln!(
            out,
            "  {}: copied through a read-only mount",
            source.origin.describe()
        );
    }
    let (class, reasons) = &plan.predicted_consistency;
    let _ = writeln!(out, "\nExpected snapshot consistency: {}", class.as_str());
    for reason in reasons {
        let _ = writeln!(out, "  {reason}");
    }
    let _ = writeln!(
        out,
        "\nResources\n  Memory limit per environment: {} MiB ({} MiB if parallel)\n  \
         Disk: 2 copies of the data (3 if parallel) plus a {} MiB reserve; sizes are \
         measured and enforced before anything is copied",
        plan.memory_per_environment() >> 20,
        (plan.memory_per_environment() * 2) >> 20,
        plan.config.resources.min_free_disk_mb
    );
    let _ = writeln!(
        out,
        "\nChecks: built-in container and database checks, {} HTTP, {} SQL",
        plan.verification.http.len(),
        plan.verification.sql.len()
    );
    for adapter in &plan.adapters {
        let maturity = if adapter.validated {
            "validated"
        } else {
            "experimental"
        };
        let _ = writeln!(
            out,
            "  adapter {} on {} ({maturity})",
            adapter.adapter, adapter.service
        );
    }
    for advisory in &plan.advisories {
        let _ = writeln!(
            out,
            "\nDocumented requirement: {}\n  {}\n  {}",
            advisory.title,
            advisory.evidence,
            advisory.remediation.as_deref().unwrap_or("")
        );
    }
    for (severity, heading) in [
        (Severity::Blocker, "BLOCKERS"),
        (Severity::Warning, "Warnings"),
        (Severity::Info, "Notes"),
    ] {
        let issues: Vec<_> = plan
            .assessment
            .issues
            .iter()
            .filter(|i| i.severity == severity)
            .collect();
        if !issues.is_empty() {
            let _ = writeln!(out, "\n{heading}");
            for issue in issues {
                let subject = issue
                    .service
                    .as_deref()
                    .map_or(String::new(), |s| format!("{s}: "));
                let _ = writeln!(
                    out,
                    "  [{}] {subject}{}\n      next: {}",
                    issue.code, issue.message, issue.remediation
                );
            }
        }
    }
    let _ = write!(
        out,
        "\nSafe to rehearse: {}",
        if plan.assessment.is_rehearsable() {
            "yes (isolation is verified again at run time)"
        } else {
            "NO"
        }
    );
    // Messages may quote configuration; never show a secret.
    plan.redactor.redact(&out)
}

pub(super) fn plan_json(plan: &Plan) -> serde_json::Value {
    serde_json::json!({
        "project": plan.project,
        "rehearsable": plan.assessment.is_rehearsable(),
        "issues": plan.assessment.issues,
        "services": plan.order.iter().filter_map(|n| plan.services.get(n)).map(|s| {
            serde_json::json!({
                "name": s.service.name,
                "current": s.baseline.reference,
                "candidate": s.candidate.reference,
            })
        }).collect::<Vec<_>>(),
        "data_sources": plan.sources.iter().map(|s| s.origin.describe()).collect::<Vec<_>>(),
        "databases": plan.databases().map(|s| &s.service.name).collect::<Vec<_>>(),
        "expected_consistency": plan.predicted_consistency.0.as_str(),
        "memory_bytes_per_environment": plan.memory_per_environment(),
        "http_checks": plan.verification.http.iter().map(|c| &c.id).collect::<Vec<_>>(),
        "sql_checks": plan.verification.sql.iter().map(|c| &c.id).collect::<Vec<_>>(),
        "documented_requirements": plan.advisories,
        "rollback": plan.config.rehearsal.rollback,
    })
}

pub(super) async fn plan(global: &Global, ui: &Ui, target: &Target) -> Result<u8, CliError> {
    let loaded = context::load_config(global.config.as_deref())?;
    let mut request = Request::new(&loaded, target)?;
    let runtime = context::runtime().await?;
    if let Some(note) = request.select_project(runtime.as_ref()).await? {
        ui.note(&note);
    }
    let mut plan = request.plan(runtime.as_ref(), loaded).await?;
    // `plan` never pulls: it only reports what is missing.
    resolve_images(runtime.as_ref(), &mut plan, false, &[]).await?;
    if ui.json {
        ui.json_value(&plan_json(&plan))
            .map_err(|e| CliError::io("cannot encode JSON", e))?;
    } else {
        ui.out(&plan_text(&plan));
    }
    Ok(if plan.assessment.is_rehearsable() {
        0
    } else {
        EXIT_BLOCKED
    })
}
