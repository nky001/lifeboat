//! The commands of an upgrade by export and restore.
//!
//! This is the only place they are defined. The export and the rehearsal run
//! them, and the generated script prints them, so what is handed to the operator
//! is what was tested.

/// Where the official PostgreSQL images kept data before version 18.
const OLD_DATA_PATH: &str = "/var/lib/postgresql/data";
/// Where they expect the volume from version 18 on.
const NEW_DATA_PATH: &str = "/var/lib/postgresql";
/// The database every cluster has, used to create and drop the others from.
pub(crate) const MAINTENANCE_DATABASE: &str = "postgres";

/// One database per line, so that none is silently left out.
pub(crate) const LIST_DATABASES_SQL: &str =
    "SELECT datname FROM pg_database WHERE NOT datistemplate AND datallowconn ORDER BY datname";

/// Everything that must be identical after a restore, one fact per line: the
/// database's owner and encoding, extensions, roles, exact row counts and
/// sequence positions.
pub(crate) const INVENTORY_SQL: &str = r#"SELECT line FROM (
  SELECT 'database owner=' || pg_get_userbyid(datdba) || ' encoding=' || pg_encoding_to_char(encoding) AS line
    FROM pg_database WHERE datname = current_database()
  UNION ALL SELECT 'role ' || rolname FROM pg_roles WHERE rolname !~ '^pg_'
  UNION ALL SELECT 'extension ' || extname FROM pg_extension
  UNION ALL SELECT 'table ' || format('%I.%I', n.nspname, c.relname) || ' rows=' ||
      (xpath('/row/c/text()', query_to_xml(
          format('SELECT count(*) AS c FROM ONLY %I.%I', n.nspname, c.relname),
          false, true, '')))[1]::text
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'm') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
      AND n.nspname NOT LIKE 'pg\_%'
  UNION ALL SELECT 'sequence ' || format('%I.%I', schemaname, sequencename) || ' last=' || coalesce(last_value::text, '-')
    FROM pg_sequences
) facts ORDER BY line COLLATE pg_catalog."C""#;

/// Where the new server's data volume must be mounted.
pub(crate) fn new_data_target(old: &str, new_major: Option<u64>, pgdata: Option<&str>) -> String {
    let relocated = old.trim_end_matches('/') == OLD_DATA_PATH
        && pgdata.is_none()
        && new_major.is_some_and(|major| major >= 18);
    if relocated { NEW_DATA_PATH } else { old }.to_owned()
}

fn owned<const N: usize>(parts: [&str; N]) -> Vec<String> {
    parts.map(str::to_owned).to_vec()
}

/// Exports roles and their settings to standard output.
pub(crate) fn roles_export(user: &str, database: &str, lock_wait: &str) -> Vec<String> {
    owned([
        "pg_dumpall",
        "--roles-only",
        lock_wait,
        "--no-password",
        "--username",
        user,
        "--database",
        database,
    ])
}

/// Exports one database to standard output.
pub(crate) fn database_export(user: &str, database: &str, lock_wait: &str) -> Vec<String> {
    owned([
        "pg_dump",
        "--format=custom",
        lock_wait,
        "--no-password",
        "--username",
        user,
        "--dbname",
        database,
    ])
}

/// Applies the exported roles. Errors for roles the image already created are
/// expected, so this does not stop at the first one.
pub(crate) fn apply_roles(user: &str) -> Vec<String> {
    owned([
        "psql",
        "--no-psqlrc",
        "--quiet",
        "--username",
        user,
        "--dbname",
        MAINTENANCE_DATABASE,
    ])
}

/// Restores one export from standard input, keeping the database's owner,
/// encoding, settings and grants. `primary` is the database the image creates on
/// first start, which has to be replaced.
pub(crate) fn restore(user: &str, database: &str, primary: &str) -> Vec<String> {
    let mut command = owned(["pg_restore", "--exit-on-error", "--username", user]);
    if database == MAINTENANCE_DATABASE {
        command.extend(owned(["--dbname", database]));
        return command;
    }
    if database == primary {
        command.extend(owned(["--clean", "--if-exists"]));
    }
    command.extend(owned(["--create", "--dbname", MAINTENANCE_DATABASE]));
    command
}

/// Rebuilds planner statistics, which an export does not carry.
pub(crate) fn analyze(user: &str) -> Vec<String> {
    owned([
        "vacuumdb",
        "--all",
        "--analyze-in-stages",
        "--quiet",
        "--username",
        user,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_18_moves_the_volume_only_when_the_old_default_is_used() {
        let old = "/var/lib/postgresql/data";
        assert_eq!(new_data_target(old, Some(18), None), "/var/lib/postgresql");
        assert_eq!(
            new_data_target("/var/lib/postgresql/data/", Some(19), None),
            "/var/lib/postgresql"
        );
        assert_eq!(new_data_target(old, Some(17), None), old);
        assert_eq!(new_data_target(old, None, None), old);
        assert_eq!(new_data_target(old, Some(18), Some("/custom")), old);
        assert_eq!(
            new_data_target("/bitnami/postgresql", Some(18), None),
            "/bitnami/postgresql"
        );
    }

    #[test]
    fn each_database_is_restored_so_that_its_own_settings_survive() {
        let line = |database: &str| restore("app", database, "shelf").join(" ");
        assert_eq!(
            line("shelf"),
            "pg_restore --exit-on-error --username app --clean --if-exists --create --dbname postgres"
        );
        assert_eq!(
            line("reports"),
            "pg_restore --exit-on-error --username app --create --dbname postgres"
        );
        assert_eq!(
            line("postgres"),
            "pg_restore --exit-on-error --username app --dbname postgres"
        );
    }
}
