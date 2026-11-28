//! Secret handling. Environment values are treated as sensitive by default: they
//! cannot be serialized or debug-printed by accident, and free text such as
//! container logs is scrubbed through a [`Redactor`] before it is stored.

use std::collections::BTreeSet;
use std::fmt;

/// Placeholder written wherever a sensitive value was removed.
pub const REDACTED: &str = "[REDACTED]";

/// A value that must never appear in logs or reports.
///
/// `Debug` prints a placeholder and the type deliberately implements neither
/// `Serialize` nor `Display`; callers must opt in through [`Secret::expose`].
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Secret(String);

impl Secret {
    /// Wraps a sensitive value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the raw value. Only pass this to the rehearsal runtime.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Environment variable names whose values are treated as credentials.
const SENSITIVE_NAME_PARTS: &[&str] = &[
    "PASSWORD",
    "PASSWD",
    "PASS",
    "SECRET",
    "TOKEN",
    "KEY",
    "CREDENTIAL",
    "AUTH",
    "COOKIE",
    "DSN",
    "PRIVATE",
    "SALT",
];

/// Values shorter than this are not scrubbed from free text: replacing every
/// occurrence of a one or two character string would destroy the evidence.
const MIN_SCRUB_LEN: usize = 4;

/// Returns true when an environment variable name suggests a credential.
pub fn is_sensitive_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SENSITIVE_NAME_PARTS.iter().any(|part| upper.contains(part))
}

/// Scrubs known secret values and common credential shapes out of free text.
#[derive(Clone, Default)]
pub struct Redactor {
    // Longest first, so a secret that contains another is removed whole.
    values: Vec<String>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Redactor({} values)", self.values.len())
    }
}

impl Redactor {
    /// Builds a redactor from environment-style `(name, value)` pairs, keeping
    /// the values of sensitive names and the passwords embedded in URLs.
    pub fn from_env<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut values = BTreeSet::new();
        for (name, value) in pairs {
            if is_sensitive_name(name) {
                values.insert(value.to_owned());
            }
            if let Some(password) = url_password(value) {
                values.insert(password.to_owned());
                values.insert(value.to_owned());
            }
        }
        Self::from_values(values)
    }

    /// Builds a redactor from explicit values.
    pub fn from_values(values: impl IntoIterator<Item = String>) -> Self {
        let mut values: Vec<String> = values
            .into_iter()
            .filter(|v| v.len() >= MIN_SCRUB_LEN)
            .collect();
        values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        values.dedup();
        Self { values }
    }

    /// Adds one more value to scrub.
    pub fn add(&mut self, value: impl Into<String>) {
        let mut values = std::mem::take(&mut self.values);
        values.push(value.into());
        *self = Self::from_values(values);
    }

    /// Returns `text` with every known secret and URL password replaced.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for value in &self.values {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), REDACTED);
            }
        }
        redact_url_credentials(&out)
    }
}

/// Extracts the password of a `scheme://user:password@host` URL.
fn url_password(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    let (_, password) = userinfo.split_once(':')?;
    (!password.is_empty()).then_some(password)
}

/// Masks the userinfo section of any URL found in free text, including URLs whose
/// password Lifeboat never saw in the configuration.
fn redact_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("://") {
        let (head, tail) = rest.split_at(pos + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\''))
            .unwrap_or(tail.len());
        let (authority, remainder) = tail.split_at(end);
        match authority.rsplit_once('@') {
            Some((userinfo, host)) if userinfo.contains(':') => {
                out.push_str(REDACTED);
                out.push('@');
                out.push_str(host);
            }
            _ => out.push_str(authority),
        }
        rest = remainder;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_the_value() {
        assert_eq!(format!("{:?}", Secret::new("hunter22")), REDACTED);
    }

    #[test]
    fn scrubs_configured_secrets_and_url_passwords_from_logs() {
        let redactor = Redactor::from_env([
            ("POSTGRES_PASSWORD", "s3cretpw"),
            ("DATABASE_URL", "postgres://app:urlpass9@db:5432/app"),
            ("TZ", "Europe/Berlin"),
        ]);
        let log = "auth s3cretpw failed; dsn urlpass9; tz Europe/Berlin; \
                   amqp://u:unknownpw@mq/ ok";
        let clean = redactor.redact(log);
        for leaked in ["s3cretpw", "urlpass9", "unknownpw"] {
            assert!(!clean.contains(leaked), "leaked {leaked}: {clean}");
        }
        assert!(clean.contains("Europe/Berlin"));
    }

    #[test]
    fn longer_secret_is_removed_whole() {
        let redactor = Redactor::from_values(["abcd".to_owned(), "abcdefgh".to_owned()]);
        assert_eq!(redactor.redact("abcdefgh"), REDACTED);
    }

    proptest::proptest! {
        #[test]
        fn a_registered_secret_never_survives(
            secret in "[a-zA-Z0-9!%^&*]{4,24}",
            before in "[ a-z]{0,20}",
            after in "[ a-z]{0,20}",
        ) {
            proptest::prop_assume!(!REDACTED.contains(&secret));
            let redactor = Redactor::from_values([secret.clone()]);
            let text = format!("{before}|{secret}|{after}");
            let needle = format!("|{}|", secret);
            proptest::prop_assert!(!redactor.redact(&text).contains(&needle));
        }
    }
}
