//! PostgreSQL evidence, collected with `psql` inside the rehearsal container.
//!
//! Running the server's own `psql` over its local socket means Lifeboat needs no
//! database port, no network path to the database and no password.

use std::time::Duration;

use lifeboat_core::checks::SqlCheck;
use lifeboat_core::deployment::Service;
use lifeboat_core::evidence::{
    Category, CheckResult, CheckStatus, DatabaseState, Measurement, TableState,
};
use lifeboat_core::runtime::{ContainerRuntime, ExecInput, ExecRequest};

/// Longest SQL result kept in a report.
const MAX_VALUE_CHARS: usize = 200;

/// Connection facts of a PostgreSQL service, from the image's documented
/// environment variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresTarget {
    /// Superuser.
    pub user: String,
    /// Application database.
    pub database: String,
}

impl PostgresTarget {
    /// Reads the official and Bitnami image conventions.
    pub fn from_service(service: &Service) -> Self {
        let first = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| service.env(n))
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let user = first(&["POSTGRES_USER", "POSTGRESQL_USERNAME"])
            .unwrap_or_else(|| "postgres".to_owned());
        let database =
            first(&["POSTGRES_DB", "POSTGRESQL_DATABASE"]).unwrap_or_else(|| user.clone());
        Self { user, database }
    }

    /// A `psql` invocation that reads its script from stdin.
    pub fn psql(&self, script: String) -> ExecRequest {
        let mut request = ExecRequest::new([
            "psql",
            "--no-psqlrc",
            "--quiet",
            "--no-align",
            "--tuples-only",
            "--set",
            "ON_ERROR_STOP=1",
            "--username",
            &self.user,
            "--dbname",
            &self.database,
            "--file",
            "-",
        ]);
        request.stdin = ExecInput::Bytes(script.into_bytes());
        request.timeout = Duration::from_secs(300);
        request.capture_limit = 16 * 1024 * 1024;
        request
    }

    async fn query(
        &self,
        runtime: &dyn ContainerRuntime,
        container: &str,
        sql: &str,
    ) -> Result<String, String> {
        let script = format!("BEGIN TRANSACTION READ ONLY;\n{sql}\n;\nROLLBACK;\n");
        let output = runtime
            .exec(container, self.psql(script))
            .await
            .map_err(|e| e.to_string())?;
        if output.exit_code != 0 {
            return Err(format!(
                "psql exited with {}: {}",
                output.exit_code,
                output.stderr_text().trim()
            ));
        }
        if output.truncated {
            return Err("query output exceeded the capture limit".into());
        }
        Ok(output.stdout_text().trim().to_owned())
    }
}

/// Tables, columns, exact row counts and invalid objects, as one JSON document
/// from a single statement so that all counts come from the same snapshot.
const STATE_QUERY: &str = r"
SELECT json_build_object(
  'tables', COALESCE((
    SELECT json_object_agg(n.nspname || '.' || c.relname, json_build_object(
      'rows', (xpath('/row/c/text()', query_to_xml(
          format('SELECT count(*) AS c FROM %I.%I', n.nspname, c.relname),
          false, true, '')))[1]::text::bigint,
      'columns', COALESCE((
        SELECT json_object_agg(a.attname, format_type(a.atttypid, a.atttypmod))
        FROM pg_attribute a
        WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped), '{}'::json)))
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition
      AND n.nspname NOT IN ('pg_catalog', 'information_schema')
      AND n.nspname NOT LIKE 'pg\_%'), '{}'::json),
  'invalid', COALESCE((
    SELECT json_agg(o ORDER BY o) FROM (
      SELECT 'index ' || indexrelid::regclass::text AS o FROM pg_index WHERE NOT indisvalid
      UNION ALL
      SELECT 'constraint ' || conname || ' on ' || conrelid::regclass::text
      FROM pg_constraint WHERE NOT convalidated AND conrelid <> 0) s), '[]'::json))";

/// Collects schema and row counts.
pub async fn collect_state(
    runtime: &dyn ContainerRuntime,
    container: &str,
    target: &PostgresTarget,
) -> Result<DatabaseState, String> {
    let text = target.query(runtime, container, STATE_QUERY).await?;
    parse_state(&text)
}

fn parse_state(text: &str) -> Result<DatabaseState, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("unreadable database state: {e}"))?;
    let missing = || "unreadable database state: missing field".to_owned();
    let mut state = DatabaseState::default();
    for (name, table) in value["tables"].as_object().ok_or_else(missing)? {
        let rows = table["rows"].as_u64().ok_or_else(missing)?;
        let columns = table["columns"]
            .as_object()
            .ok_or_else(missing)?
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
            .collect();
        state
            .tables
            .insert(name.clone(), TableState { columns, rows });
    }
    for object in value["invalid"].as_array().ok_or_else(missing)? {
        state
            .invalid_objects
            .push(object.as_str().unwrap_or_default().to_owned());
    }
    Ok(state)
}

/// Runs one user or adapter SQL check.
pub async fn run_sql_check(
    runtime: &dyn ContainerRuntime,
    container: &str,
    target: &PostgresTarget,
    check: &SqlCheck,
) -> CheckResult {
    let outcome = target.query(runtime, container, &check.query).await;
    evaluate_sql(check, outcome)
}

fn evaluate_sql(check: &SqlCheck, outcome: Result<String, String>) -> CheckResult {
    let (status, detail, value) = match outcome {
        // A query that errors is a failure: after a migration, a missing table
        // is exactly what these checks exist to catch.
        Err(error) => (CheckStatus::Failed, error, None),
        Ok(output) => {
            let shown: String = output.chars().take(MAX_VALUE_CHARS).collect();
            let status = match &check.equals {
                Some(expected) if expected != &output => CheckStatus::Failed,
                _ => CheckStatus::Passed,
            };
            let detail = match &check.equals {
                Some(expected) => format!("result {shown:?}, expected {expected:?}"),
                None => format!("result {shown:?}"),
            };
            let value = output
                .parse::<i64>()
                .map(serde_json::Value::from)
                .or_else(|_| output.parse::<f64>().map(serde_json::Value::from))
                .unwrap_or_else(|_| serde_json::Value::from(shown));
            (status, detail, Some(value))
        }
    };
    CheckResult {
        id: format!("sql:{}", check.id),
        category: Category::Database,
        title: format!("SQL check {}", check.id),
        mandatory: check.mandatory,
        status,
        detail,
        measurements: check
            .compare
            .map(|rule| Measurement {
                name: "result".into(),
                value,
                rule,
            })
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lifeboat_core::deployment::EnvVar;
    use lifeboat_core::evidence::CompareRule;
    use lifeboat_core::secret::Secret;

    #[test]
    fn defaults_follow_the_official_image() {
        let mut service = Service::default();
        assert_eq!(
            PostgresTarget::from_service(&service),
            PostgresTarget {
                user: "postgres".into(),
                database: "postgres".into()
            }
        );
        service.environment = vec![EnvVar {
            name: "POSTGRES_USER".into(),
            value: Secret::new("app"),
        }];
        assert_eq!(PostgresTarget::from_service(&service).database, "app");
    }

    #[test]
    fn parses_the_state_document() {
        let state = parse_state(
            r#"{"tables":{"public.a":{"rows":3,"columns":{"id":"integer"}}},"invalid":["index x"]}"#,
        )
        .unwrap();
        assert_eq!(state.tables["public.a"].rows, 3);
        assert_eq!(state.invalid_objects, ["index x"]);
        assert!(parse_state("{}").is_err());
    }

    #[test]
    fn sql_results_are_judged_and_measured() {
        let check = SqlCheck {
            id: "n".into(),
            service: "db".into(),
            query: "select 1".into(),
            equals: Some("5".into()),
            compare: Some(CompareRule::NotDecreased),
            mandatory: true,
        };
        let passed = evaluate_sql(&check, Ok("5".into()));
        assert_eq!(passed.status, CheckStatus::Passed);
        assert_eq!(passed.measurements[0].value, Some(5.into()));
        assert_eq!(
            evaluate_sql(&check, Ok("4".into())).status,
            CheckStatus::Failed
        );
        let errored = evaluate_sql(&check, Err("relation does not exist".into()));
        assert_eq!(errored.status, CheckStatus::Failed);
        assert_eq!(errored.measurements[0].value, None);
    }
}
