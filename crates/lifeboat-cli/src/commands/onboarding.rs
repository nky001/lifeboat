//! What `init` learns from the current directory, so that the first
//! configuration already describes the user's own deployment.
//!
//! Everything here is best-effort and read-only. Without Docker or a Compose
//! file, `init` still writes the commented template.

use lifeboat_core::runtime::ContainerRuntime;
use lifeboat_discovery::{
    ComposeCli, ComposeSource, Detection, detect_project, parse_compose_config,
};

use crate::context;
use crate::ui::Ui;

/// Facts used to fill the template. No environment values are kept.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// The running project, when one could be determined.
    pub(super) project: Option<String>,
    /// `(service, image)` of services that are candidates for an upgrade.
    pub(super) services: Vec<(String, String)>,
}

pub(super) async fn look_around(ui: &Ui) -> Option<Found> {
    let directory = std::env::current_dir().ok()?;
    let source = match ComposeSource::resolve(Vec::new(), None, &directory) {
        Ok(source) => source,
        Err(error) => {
            ui.note(&format!("{error}; writing a generic configuration"));
            return None;
        }
    };
    let deployment = match ComposeCli::default().config_json(&source).await {
        Ok(json) => parse_compose_config(&json),
        Err(error) => Err(error),
    };
    let deployment = match deployment {
        Ok(deployment) => deployment,
        Err(error) => {
            ui.note(&format!(
                "cannot read the Compose project ({error}); writing a generic configuration"
            ));
            return None;
        }
    };
    let services = deployment
        .services
        .values()
        .filter_map(|s| Some((s.name.clone(), s.image.as_ref()?.to_string())))
        .collect();

    let mut project = None;
    if let Ok(runtime) = context::runtime().await
        && let Ok(projects) = runtime.compose_projects().await
    {
        project = match detect_project(&deployment.project, &source.files, &projects) {
            Detection::Default => Some(deployment.project.clone()),
            Detection::Found(name) => Some(name),
            Detection::Ambiguous(names) => ui
                .choose(
                    "Which running deployment is this configuration for?",
                    &names,
                )
                .and_then(|index| names.get(index).cloned()),
            Detection::NotRunning => {
                ui.note("no running containers were found for this Compose project");
                None
            }
        };
    }
    if let Some(name) = &project {
        ui.note(&format!("found the running project {name:?}"));
    }
    Some(Found { project, services })
}

const PROJECT_PLACEHOLDER: &str = "# project = \"my-stack\"";
const CANDIDATE_PLACEHOLDER: &str = "# app = \"ghcr.io/example/app:2.0.0\"";

/// Fills the two placeholders of the template. Candidate lines stay commented:
/// choosing a version is the user's decision.
pub(super) fn customize(template: &str, found: &Found) -> String {
    let mut out = template.to_owned();
    if let Some(project) = &found.project {
        out = out.replace(
            PROJECT_PLACEHOLDER,
            &format!("project = {}", quote(project)),
        );
    }
    if !found.services.is_empty() {
        let lines: Vec<String> = found
            .services
            .iter()
            .map(|(name, image)| format!("# {} = {}   # current", quote(name), quote(image)))
            .collect();
        out = out.replace(CANDIDATE_PLACEHOLDER, &lines.join("\n"));
    }
    out
}

/// A TOML basic string. Control characters, which could end the line, are
/// removed.
fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars().filter(|c| !c.is_control()) {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lifeboat_config::TEMPLATE;

    #[test]
    fn the_template_keeps_both_placeholders() {
        assert!(TEMPLATE.contains(PROJECT_PLACEHOLDER));
        assert!(TEMPLATE.contains(CANDIDATE_PLACEHOLDER));
    }

    #[test]
    fn a_customized_configuration_is_valid_and_selects_the_project() {
        let found = Found {
            project: Some("paperless".into()),
            services: vec![("web".into(), "example/web:1".into())],
        };
        let text = customize(TEMPLATE, &found);
        let config = lifeboat_config::parse(&text).unwrap();
        assert_eq!(config.deployment.project.as_deref(), Some("paperless"));
        assert!(config.candidate.images.is_empty(), "no version is chosen");
        assert!(text.contains("# \"web\" = \"example/web:1\""));
    }

    #[test]
    fn hostile_names_cannot_inject_settings() {
        let found = Found {
            project: Some("a\"\n[rehearsal]\nkeep_on_failure = true\n#".into()),
            services: vec![("s".into(), "i\nexclude_services = ['db']".into())],
        };
        let config = lifeboat_config::parse(&customize(TEMPLATE, &found)).unwrap();
        assert!(!config.rehearsal.keep_on_failure);
        assert!(config.rehearsal.exclude_services.is_empty());
    }
}
