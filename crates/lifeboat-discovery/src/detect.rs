//! Finding which running project a set of Compose files belongs to.
//!
//! Compose derives a default project name from the directory, but a stack is
//! often started with another name (`-p`, `COMPOSE_PROJECT_NAME`, a deployment
//! tool). Using the wrong name would silently find no production containers.

use std::path::{Path, PathBuf};

use lifeboat_core::runtime::ComposeProject;

/// The outcome of looking for the running deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detection {
    /// The default name has containers: use it.
    Default,
    /// Exactly one other project was started from these files.
    Found(String),
    /// Several projects were started from these files; the user must choose.
    Ambiguous(Vec<String>),
    /// No project was started from these files.
    NotRunning,
}

/// Matches on the Compose files recorded on each container, which identifies a
/// deployment far more reliably than similar service names.
pub fn detect_project(
    default_name: &str,
    compose_files: &[PathBuf],
    projects: &[ComposeProject],
) -> Detection {
    if projects.iter().any(|p| p.name == default_name) {
        return Detection::Default;
    }
    let ours: Vec<PathBuf> = compose_files.iter().map(|f| normalize(f)).collect();
    let mut matches: Vec<String> = projects
        .iter()
        .filter(|p| {
            p.config_files
                .iter()
                .any(|f| ours.contains(&normalize(Path::new(f))))
        })
        .map(|p| p.name.clone())
        .collect();
    matches.sort();
    match matches.len() {
        0 => Detection::NotRunning,
        1 => Detection::Found(matches.remove(0)),
        _ => Detection::Ambiguous(matches),
    }
}

/// Resolves symlinks when the file is visible; otherwise compares as written.
fn normalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, file: &str) -> ComposeProject {
        ComposeProject {
            name: name.into(),
            config_files: vec![file.into()],
            running: 1,
        }
    }

    fn detect(projects: &[ComposeProject]) -> Detection {
        detect_project("stack", &["/srv/a/compose.yaml".into()], projects)
    }

    #[test]
    fn the_default_name_wins_when_it_has_containers() {
        let projects = [
            project("stack", "/elsewhere/compose.yaml"),
            project("other", "/srv/a/compose.yaml"),
        ];
        assert_eq!(detect(&projects), Detection::Default);
    }

    #[test]
    fn a_single_project_from_the_same_file_is_selected() {
        let projects = [
            project("prod", "/srv/a/compose.yaml"),
            project("unrelated", "/srv/b/compose.yaml"),
        ];
        assert_eq!(detect(&projects), Detection::Found("prod".into()));
    }

    #[test]
    fn several_matches_are_never_guessed_between() {
        let projects = [
            project("staging", "/srv/a/compose.yaml"),
            project("prod", "/srv/a/compose.yaml"),
        ];
        assert_eq!(
            detect(&projects),
            Detection::Ambiguous(vec!["prod".into(), "staging".into()])
        );
    }

    #[test]
    fn unrelated_projects_are_ignored() {
        let projects = [project("web", "/srv/b/compose.yaml")];
        assert_eq!(detect(&projects), Detection::NotRunning);
        assert_eq!(detect(&[]), Detection::NotRunning);
    }
}
