//! Declarative check definitions.
//!
//! User configuration and application adapters both produce these types, so there
//! is exactly one implementation of each kind of check.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::evidence::CompareRule;
use crate::secret::Secret;

fn yes() -> bool {
    true
}

/// A header whose value must be treated as sensitive.
#[derive(Debug, Clone)]
pub struct SecretHeader {
    /// Header name.
    pub name: String,
    /// Header value.
    pub value: Secret,
}

/// HTTP methods Lifeboat will send. State-changing methods require an explicit
/// per-check opt-in even though they only ever reach rehearsal containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    /// GET.
    #[default]
    Get,
    /// HEAD.
    Head,
    /// POST.
    Post,
}

impl HttpMethod {
    /// The wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
        }
    }
}

/// An assertion about a JSON response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonExpectation {
    /// RFC 6901 JSON pointer.
    pub pointer: String,
    /// Required value. When absent, the field only has to exist.
    #[serde(default)]
    pub equals: Option<serde_json::Value>,
}

/// A response value compared between baseline and candidate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonMeasure {
    /// Name shown in reports.
    pub name: String,
    /// RFC 6901 JSON pointer.
    pub pointer: String,
    /// Comparison rule.
    pub rule: CompareRule,
}

/// An HTTP request sent from inside the rehearsal network.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpCheck {
    /// Unique ID.
    pub id: String,
    /// Target service.
    pub service: String,
    /// Container port.
    pub port: u16,
    /// Request path, starting with `/`.
    pub path: String,
    /// Method.
    #[serde(default)]
    pub method: HttpMethod,
    /// Opt-in required for POST.
    #[serde(default)]
    pub allow_state_changing: bool,
    /// Request body.
    #[serde(default)]
    pub body: Option<String>,
    /// Non-sensitive headers.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// `header name -> host environment variable` for credentials, so that they
    /// never appear in the configuration file.
    #[serde(default)]
    pub headers_from_env: BTreeMap<String, String>,
    /// Accepted status codes. Defaults to 200.
    #[serde(default = "default_statuses")]
    pub expect_status: Vec<u16>,
    /// JSON assertions.
    #[serde(default)]
    pub expect_json: Vec<JsonExpectation>,
    /// Compared values.
    #[serde(default)]
    pub measure: Vec<JsonMeasure>,
    /// Number of requests, used for the latency median.
    #[serde(default = "default_samples")]
    pub samples: u8,
    /// Whether the check affects the verdict.
    #[serde(default = "yes")]
    pub mandatory: bool,
    /// Resolved sensitive headers; filled in at load time, never serialized.
    #[serde(skip)]
    pub secret_headers: Vec<SecretHeader>,
}

fn default_statuses() -> Vec<u16> {
    vec![200]
}

fn default_samples() -> u8 {
    3
}

/// A read-only query against a rehearsal database.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlCheck {
    /// Unique ID.
    pub id: String,
    /// PostgreSQL service.
    pub service: String,
    /// A query returning a single value.
    pub query: String,
    /// Required result, compared as text.
    #[serde(default)]
    pub equals: Option<String>,
    /// How the result should compare between environments.
    #[serde(default)]
    pub compare: Option<CompareRule>,
    /// Whether the check affects the verdict.
    #[serde(default = "yes")]
    pub mandatory: bool,
}

/// How database differences are judged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabasePolicy {
    /// `schema.table` entries whose rows must not disappear.
    #[serde(default)]
    pub protected_tables: Vec<String>,
}

/// How file differences are judged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePolicy {
    /// `service:/absolute/path` prefixes whose files must survive unchanged.
    #[serde(default)]
    pub protected: Vec<String>,
    /// `service:/absolute/path` prefixes excluded from comparison (caches, logs).
    #[serde(default)]
    pub ignored: Vec<String>,
}

/// Everything to verify in each environment.
#[derive(Debug, Clone, Default)]
pub struct VerificationPlan {
    /// HTTP checks.
    pub http: Vec<HttpCheck>,
    /// SQL checks.
    pub sql: Vec<SqlCheck>,
    /// Database policy.
    pub database: DatabasePolicy,
    /// File policy.
    pub files: FilePolicy,
    /// Log substrings that indicate a fatal error, per service.
    pub fatal_log_patterns: BTreeMap<String, Vec<String>>,
}

/// A check definition that cannot be executed safely.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("check {id:?}: {reason}")]
pub struct InvalidCheck {
    /// Check ID.
    pub id: String,
    /// What is wrong.
    pub reason: String,
}

fn is_check_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn has_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

impl HttpCheck {
    /// Validates the definition.
    pub fn validate(&self) -> Result<(), InvalidCheck> {
        let fail = |reason: &str| {
            Err(InvalidCheck {
                id: self.id.clone(),
                reason: reason.to_owned(),
            })
        };
        if !is_check_id(&self.id) {
            return fail("id must use letters, digits, `-`, `_` or `.`");
        }
        if self.port == 0 {
            return fail("port must not be zero");
        }
        if !self.path.starts_with('/') || has_control_chars(&self.path) || self.path.contains(' ') {
            return fail("path must start with `/` and contain no spaces or control characters");
        }
        if self.method == HttpMethod::Post && !self.allow_state_changing {
            return fail("POST requires `allow_state_changing = true`");
        }
        let mut headers = self.headers.iter().chain(&self.headers_from_env);
        if headers.any(|(k, v)| has_control_chars(k) || has_control_chars(v) || k.contains(':')) {
            return fail("headers must not contain control characters, and names no `:`");
        }
        if self.expect_status.is_empty() {
            return fail("expect_status must not be empty");
        }
        if self.samples == 0 || self.samples > 20 {
            return fail("samples must be between 1 and 20");
        }
        let pointers = self
            .expect_json
            .iter()
            .map(|e| &e.pointer)
            .chain(self.measure.iter().map(|m| &m.pointer));
        for pointer in pointers {
            if !pointer.is_empty() && !pointer.starts_with('/') {
                return fail("JSON pointers must start with `/`");
            }
        }
        Ok(())
    }
}

impl SqlCheck {
    /// Validates the definition.
    pub fn validate(&self) -> Result<(), InvalidCheck> {
        let fail = |reason: &str| {
            Err(InvalidCheck {
                id: self.id.clone(),
                reason: reason.to_owned(),
            })
        };
        if !is_check_id(&self.id) {
            return fail("id must use letters, digits, `-`, `_` or `.`");
        }
        if self.query.trim().is_empty() {
            return fail("query must not be empty");
        }
        if self.equals.is_none() && self.compare.is_none() {
            return fail("set `equals`, `compare` or both; otherwise nothing is verified");
        }
        // The query runs as the database superuser. One statement beginning
        // with SELECT or WITH cannot be `COPY ... TO PROGRAM`, and cannot
        // `COMMIT` out of the read-only transaction it runs in.
        let statement = self.query.trim();
        let statement = statement.strip_suffix(';').unwrap_or(statement);
        let first_word: String = statement
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        if !["select", "with"]
            .iter()
            .any(|word| first_word.eq_ignore_ascii_case(word))
            || statement.contains(';')
        {
            return fail("query must be a single SELECT or WITH statement without `;`");
        }
        // psql treats a leading backslash as a meta-command, which can run shell
        // commands inside the container.
        if self.query.contains('\\') {
            return fail("query must not contain backslashes");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(path: &str) -> HttpCheck {
        HttpCheck {
            id: "a".into(),
            service: "app".into(),
            port: 80,
            path: path.into(),
            method: HttpMethod::Get,
            allow_state_changing: false,
            body: None,
            headers: BTreeMap::new(),
            headers_from_env: BTreeMap::new(),
            expect_status: vec![200],
            expect_json: Vec::new(),
            measure: Vec::new(),
            samples: 1,
            mandatory: true,
            secret_headers: Vec::new(),
        }
    }

    #[test]
    fn post_needs_explicit_opt_in() {
        let mut check = http("/x");
        check.method = HttpMethod::Post;
        assert!(check.validate().is_err());
        check.allow_state_changing = true;
        assert!(check.validate().is_ok());
    }

    #[test]
    fn rejects_injectable_values() {
        assert!(http("/a b").validate().is_err());
        assert!(http("http://evil/").validate().is_err());
        assert!(http("/a\nurl=http://evil").validate().is_err());
        let mut check = http("/");
        check.headers.insert("X".into(), "a\r\nB: c".into());
        assert!(check.validate().is_err());
    }

    #[test]
    fn audit_sql_checks_are_a_single_read_query() {
        // As superuser, `COPY ... TO PROGRAM` runs commands, and `COMMIT` leaves
        // the read-only transaction.
        let check = |query: &str| SqlCheck {
            id: "q".into(),
            service: "db".into(),
            query: query.into(),
            equals: Some("1".into()),
            compare: None,
            mandatory: true,
        };
        for bad in [
            "copy (select 1) to program 'id'",
            "select 1; copy t to program 'id'",
            "commit; drop table t",
            "delete from t",
            "  -- c\nselect 1",
        ] {
            assert!(check(bad).validate().is_err(), "accepted {bad:?}");
        }
        for good in [
            "select 1",
            "  SELECT count(*) FROM t;",
            "with x as (select 1) select * from x",
        ] {
            assert!(check(good).validate().is_ok(), "rejected {good:?}");
        }
    }

    #[test]
    fn sql_meta_commands_and_vacuous_checks_are_rejected() {
        let mut check = SqlCheck {
            id: "q".into(),
            service: "db".into(),
            query: "\\! id".into(),
            equals: Some("1".into()),
            compare: None,
            mandatory: true,
        };
        assert!(check.validate().is_err());
        check.query = "select 1".into();
        assert!(check.validate().is_ok());
        check.equals = None;
        assert!(check.validate().is_err());
    }
}
