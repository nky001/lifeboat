//! Renders the script that performs a rehearsed upgrade.
//!
//! It takes names, image references and paths. It is never given an environment
//! value, so it cannot write a credential to disk.

use lifeboat_core::deployment::{Mount, MountKind, Service};

use super::procedure;
use crate::plan::is_first_boot_mount;

const SCRIPT: &str = include_str!("upgrade.sh.in");
/// File names, which the script and the command line rely on.
pub const SCRIPT_FILE: &str = "upgrade.sh";
/// The Compose override the script applies.
pub const COMPOSE_FILE: &str = "compose.upgrade.yaml";

/// An image a service moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewImage {
    pub(crate) service: String,
    pub(crate) reference: String,
    pub(crate) id: String,
}

/// Everything the script needs to know.
#[derive(Debug)]
pub(crate) struct Runbook<'a> {
    pub(crate) run: &'a str,
    pub(crate) version: &'a str,
    pub(crate) project: &'a str,
    pub(crate) compose_files: &'a [String],
    /// The database service as production runs it.
    pub(crate) database: &'a Service,
    pub(crate) user: &'a str,
    pub(crate) primary: &'a str,
    pub(crate) old_image_id: &'a str,
    pub(crate) new_images: &'a [NewImage],
    /// Where production mounts the data, and where the new version wants it.
    pub(crate) old_target: &'a str,
    pub(crate) new_target: &'a str,
    pub(crate) new_major: Option<u64>,
    pub(crate) lock_wait_secs: u64,
    pub(crate) wait_secs: u64,
}

/// The two files of an upgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Files {
    pub(crate) script: String,
    pub(crate) compose: String,
}

/// Quotes a value for a POSIX shell.
pub(crate) fn shell_quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:@=".contains(c));
    if plain {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

/// A value as a YAML scalar that Compose will not interpolate. JSON strings are
/// valid YAML.
fn yaml(value: &str) -> String {
    serde_json::Value::from(value.replace('$', "$$")).to_string()
}

/// Text that is safe inside a one-line comment.
fn comment(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

const USER_SLOT: &str = "\u{1}user";
const DATABASE_SLOT: &str = "\u{1}database";
const PRIMARY_SLOT: &str = "\u{1}primary";

/// Writes a procedure command as a line of the script. Slots become the
/// script's variables; everything else is quoted.
fn line(command: &[String]) -> String {
    command
        .iter()
        .map(|part| match part.as_str() {
            USER_SLOT => "\"$DB_USER\"".to_owned(),
            DATABASE_SLOT => "\"$database\"".to_owned(),
            PRIMARY_SLOT => "\"$PRIMARY_DB\"".to_owned(),
            other => shell_quote(other),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where the upgraded data goes: a new name next to the old one.
fn new_data(runbook: &Runbook<'_>, mount: &Mount) -> (&'static str, String) {
    let suffix = runbook.run.rsplit('-').next().unwrap_or(runbook.run);
    let version = runbook
        .new_major
        .map_or_else(|| "new".to_owned(), |major| format!("pg{major}"));
    match &mount.kind {
        MountKind::Bind(path) => (
            "bind",
            format!("{}-{version}-{suffix}", path.trim_end_matches('/')),
        ),
        MountKind::Volume(name) => ("volume", format!("{name}-{version}-{suffix}")),
        _ => ("volume", format!("{}-{version}-{suffix}", runbook.project)),
    }
}

/// The override. The database's volume list is replaced as a whole, so that the
/// old data path and first-boot scripts are gone.
fn compose_file(runbook: &Runbook<'_>, kind: &str, data: &str) -> String {
    const NEW_VOLUME: &str = "lifeboat_upgraded_data";
    let mut volumes = Vec::new();
    let mut declared = Vec::new();
    for mount in &runbook.database.mounts {
        if runbook.database.injected_mounts.contains(&mount.target) {
            continue; // Comes from `secrets` or `configs`, not from `volumes`.
        }
        if is_first_boot_mount(runbook.database, &mount.target) {
            continue;
        }
        let (kind, source, target) = if mount.target == runbook.old_target {
            let source = if kind == "bind" { data } else { NEW_VOLUME };
            (kind, Some(source.to_owned()), runbook.new_target)
        } else {
            match &mount.kind {
                MountKind::Bind(path) => ("bind", Some(path.clone()), mount.target.as_str()),
                MountKind::Volume(name) => {
                    let key = format!("lifeboat_kept_{}", declared.len());
                    declared.push(format!(
                        "  {key}:\n    name: {}\n    external: true\n",
                        yaml(name)
                    ));
                    ("volume", Some(key), mount.target.as_str())
                }
                MountKind::Tmpfs => ("tmpfs", None, mount.target.as_str()),
                _ => ("volume", None, mount.target.as_str()),
            }
        };
        let mut entry = format!("      - type: {kind}\n");
        if let Some(source) = source {
            entry.push_str(&format!("        source: {}\n", yaml(&source)));
        }
        entry.push_str(&format!("        target: {}\n", yaml(target)));
        if mount.read_only {
            entry.push_str("        read_only: true\n");
        }
        volumes.push(entry);
    }
    if kind == "volume" {
        declared.push(format!("  {NEW_VOLUME}:\n    name: {}\n", yaml(data)));
    }

    let mut out = format!(
        "# Generated by Lifeboat {} from rehearsal {}. Used by {SCRIPT_FILE}.\nservices:\n",
        comment(runbook.version),
        comment(runbook.run)
    );
    for image in runbook.new_images {
        out.push_str(&format!(
            "  {}:\n    image: {}\n    pull_policy: never\n",
            yaml(&image.service),
            yaml(&image.reference)
        ));
        if image.service == runbook.database.name {
            out.push_str("    volumes: !override\n");
            out.extend(volumes.iter().map(String::as_str));
        }
    }
    if !declared.is_empty() {
        out.push_str("volumes:\n");
        out.extend(declared.iter().map(String::as_str));
    }
    out
}

/// The second override, which takes the database off every network while it is
/// moved. A client that is cut off cannot write what the export has already
/// passed, or into a restore that may still be thrown away.
fn isolation_file(service: &str) -> String {
    format!(
        "services:\n  {}:\n    network_mode: none\n    networks: !reset []\n    ports: !reset []\n    links: !reset []",
        yaml(service)
    )
}

/// The change that makes the upgrade permanent, as it would be typed.
fn edit_lines(runbook: &Runbook<'_>, kind: &str, data: &str) -> String {
    let service = &runbook.database.name;
    let image = runbook
        .new_images
        .iter()
        .find(|i| &i.service == service)
        .map_or("", |i| i.reference.as_str());
    let mut out = format!(
        "  services:\n    {}:\n      image: {}\n      volumes:\n        - {}:{}\n",
        comment(service),
        comment(image),
        comment(data),
        comment(runbook.new_target),
    );
    if kind == "volume" {
        out.push_str(&format!(
            "  volumes:\n    {}:\n      external: true\n",
            comment(data)
        ));
    }
    out
}

/// Renders both files, or `None` when the data mount cannot be found.
pub(crate) fn render(runbook: &Runbook<'_>) -> Option<Files> {
    let mount = runbook
        .database
        .mounts
        .iter()
        .find(|m| m.target == runbook.old_target)?;
    let (kind, data) = new_data(runbook, mount);
    let lock_wait = format!("--lock-wait-timeout={}", runbook.lock_wait_secs * 1000);
    let list = |values: Vec<String>| {
        values
            .iter()
            .map(|v| shell_quote(v))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let replacements = [
        (
            "SERVICE_NOTE",
            comment(&format!("{:?}", runbook.database.name)),
        ),
        ("PROJECT_NOTE", comment(&format!("{:?}", runbook.project))),
        ("VERSION", comment(runbook.version)),
        ("RUN", comment(runbook.run)),
        ("PROJECT", shell_quote(runbook.project)),
        ("SERVICE", shell_quote(&runbook.database.name)),
        ("USER", shell_quote(runbook.user)),
        ("PRIMARY", shell_quote(runbook.primary)),
        ("OLD_IMAGE_ID", shell_quote(runbook.old_image_id)),
        ("DATA_KIND", kind.to_owned()),
        ("DATA", shell_quote(&data)),
        ("WAIT", runbook.wait_secs.to_string()),
        ("FILES", list(runbook.compose_files.to_vec())),
        (
            "IMAGES",
            list(
                runbook
                    .new_images
                    .iter()
                    .flat_map(|i| [i.reference.clone(), i.id.clone()])
                    .collect(),
            ),
        ),
        (
            "EDIT",
            edit_lines(runbook, kind, &data).trim_end().to_owned(),
        ),
        ("ISOLATE", isolation_file(&runbook.database.name)),
        ("INVENTORY_SQL", procedure::INVENTORY_SQL.to_owned()),
        ("LIST_SQL", shell_quote(procedure::LIST_DATABASES_SQL)),
        (
            "ROLES_EXPORT",
            line(&procedure::roles_export(
                USER_SLOT,
                PRIMARY_SLOT,
                &lock_wait,
            )),
        ),
        (
            "DATABASE_EXPORT",
            line(&procedure::database_export(
                USER_SLOT,
                DATABASE_SLOT,
                &lock_wait,
            )),
        ),
        ("APPLY_ROLES", line(&procedure::apply_roles(USER_SLOT))),
        (
            "RESTORE_MAINTENANCE",
            line(&procedure::restore(
                USER_SLOT,
                procedure::MAINTENANCE_DATABASE,
                PRIMARY_SLOT,
            )),
        ),
        (
            "RESTORE_PRIMARY",
            line(&procedure::restore(USER_SLOT, PRIMARY_SLOT, PRIMARY_SLOT)),
        ),
        (
            "RESTORE_OTHER",
            line(&procedure::restore(USER_SLOT, DATABASE_SLOT, PRIMARY_SLOT)),
        ),
        ("ANALYZE", line(&procedure::analyze(USER_SLOT))),
    ];
    // One pass over the template, so that a value containing `@@` stays a value.
    let mut script = String::with_capacity(SCRIPT.len() * 2);
    for (index, piece) in SCRIPT.split("@@").enumerate() {
        if index % 2 == 0 {
            script.push_str(piece);
        } else {
            let (_, value) = replacements.iter().find(|(name, _)| *name == piece)?;
            script.push_str(value);
        }
    }
    Some(Files {
        compose: compose_file(runbook, kind, &data),
        script,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lifeboat_core::deployment::{EnvVar, ServiceRole};
    use lifeboat_core::secret::Secret;

    fn mount(kind: MountKind, target: &str) -> Mount {
        Mount {
            kind,
            target: target.into(),
            read_only: false,
        }
    }

    fn database() -> Service {
        let mut service = Service {
            name: "db".into(),
            role: ServiceRole::Postgres,
            ..Service::default()
        };
        service.environment = vec![EnvVar {
            name: "POSTGRES_PASSWORD".into(),
            value: Secret::new("hunter2-secret"),
        }];
        service.mounts = vec![
            mount(
                MountKind::Volume("shop_data".into()),
                "/var/lib/postgresql/data",
            ),
            mount(
                MountKind::Bind("/srv/init.sql".into()),
                "/docker-entrypoint-initdb.d/init.sql",
            ),
            mount(MountKind::Bind("/srv/pg.conf".into()), "/etc/pg.conf"),
            mount(
                MountKind::Bind("/srv/pw".into()),
                "/run/secrets/db_password",
            ),
        ];
        service
            .injected_mounts
            .insert("/run/secrets/db_password".into());
        service
    }

    fn render_with(project: &str, files: &[String]) -> Files {
        let database = database();
        let images = [NewImage {
            service: "db".into(),
            reference: "postgres:18-alpine".into(),
            id: "sha256:new".into(),
        }];
        render(&Runbook {
            run: "20270102000000-abc123",
            version: "0.3.0",
            project,
            compose_files: files,
            database: &database,
            user: "app",
            primary: "shop",
            old_image_id: "sha256:old",
            new_images: &images,
            old_target: "/var/lib/postgresql/data",
            new_target: "/var/lib/postgresql",
            new_major: Some(18),
            lock_wait_secs: 60,
            wait_secs: 600,
        })
        .unwrap()
    }

    #[test]
    fn values_are_quoted_for_the_shell() {
        assert_eq!(shell_quote("plain-1.sql"), "plain-1.sql");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a'b $c"), r"'a'\''b $c'");
    }

    #[test]
    fn hostile_names_stay_values() {
        let files = render_with("a'; rm -rf / #@@USER@@", &["/srv/my app/$x.yaml".into()]);
        assert!(
            files
                .script
                .contains(r"PROJECT='a'\''; rm -rf / #@@USER@@'")
        );
        assert!(
            files
                .script
                .contains("COMPOSE_FILES=('/srv/my app/$x.yaml')")
        );
    }

    #[test]
    fn no_environment_value_is_written() {
        let files = render_with("shop", &["/srv/compose.yaml".into()]);
        assert!(!files.script.contains("hunter2-secret"));
        assert!(!files.compose.contains("hunter2-secret"));
    }

    #[test]
    fn the_script_never_deletes_anything() {
        let script = render_with("shop", &["/srv/compose.yaml".into()]).script;
        for forbidden in ["rm ", "volume rm", "down", "prune", "--volumes", "--clean "] {
            let hit = script
                .lines()
                .filter(|l| !l.trim_start().starts_with('#'))
                .filter(|l| !l.contains("pg_restore"))
                .any(|l| l.contains(forbidden));
            assert!(!hit, "{forbidden:?} appears in the script");
        }
    }

    #[test]
    fn the_script_runs_exactly_the_rehearsed_commands() {
        let script = render_with("shop", &["/srv/compose.yaml".into()]).script;
        assert!(script.contains(
            "pg_restore --exit-on-error --username \"$DB_USER\" --clean --if-exists --create --dbname postgres"
        ));
        assert!(script.contains(
            "pg_dump --format=custom --lock-wait-timeout=60000 --no-password --username \"$DB_USER\" --dbname \"$database\""
        ));
        assert!(!script.contains("@@"));
        assert!(script.contains("- shop_data-pg18-abc123:/var/lib/postgresql"));
        assert!(script.contains("external: true"));
    }

    #[test]
    fn the_override_moves_the_data_and_drops_first_boot_scripts() {
        let compose = render_with("shop", &["/srv/compose.yaml".into()]).compose;
        assert!(compose.contains("volumes: !override"));
        assert!(compose.contains("pull_policy: never"));
        assert!(compose.contains("target: \"/var/lib/postgresql\""));
        assert!(compose.contains("name: \"shop_data-pg18-abc123\""));
        assert!(compose.contains("source: \"/srv/pg.conf\""));
        assert!(!compose.contains("initdb"));
        assert!(!compose.contains("/run/secrets"));
        assert!(!compose.contains("/var/lib/postgresql/data"));
    }

    #[test]
    fn an_old_bash_is_refused_before_anything_is_stopped() {
        let script = render_with("shop", &["/srv/compose.yaml".into()]).script;
        let check = script.find("bash 4.4 or newer is needed").unwrap();
        assert!(check < script.find("INVENTORY_SQL=").unwrap());
        assert!(check < script.find("\"${OLD[@]}\" stop").unwrap());
    }

    #[test]
    fn the_database_is_moved_without_a_network() {
        let script = render_with("shop", &["/srv/compose.yaml".into()]).script;
        assert!(script.contains(
            "  \"db\":\n    network_mode: none\n    networks: !reset []\n    ports: !reset []\n"
        ));
        assert!(script.contains("\"${OLD_ALONE[@]}\" up --detach --no-deps \"$SERVICE\""));
        assert!(script.contains("\"${NEW_ALONE[@]}\" up --detach --no-deps \"$SERVICE\""));
    }

    #[test]
    fn the_script_is_valid_bash() {
        let script = render_with("it's a shop", &["/srv/compose.yaml".into()]).script;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SCRIPT_FILE);
        std::fs::write(&path, &script).unwrap();
        // Skipped where there is no bash, as on a bare Windows checkout.
        if let Ok(output) = std::process::Command::new("bash")
            .arg("-n")
            .arg(&path)
            .output()
            && cfg!(unix)
        {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
