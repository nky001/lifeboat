//! Identifiers. Validated on construction because they end up in Docker resource
//! names and filesystem paths.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Error for an identifier that is not safe to use in names or paths.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid identifier {0:?}: expected 1-64 characters of [a-z0-9-], starting with [a-z0-9]")]
pub struct InvalidId(pub String);

fn is_safe_token(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    value.len() <= 64
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

macro_rules! safe_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Returns the identifier text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidId;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                if is_safe_token(&value) {
                    Ok(Self(value))
                } else {
                    Err(InvalidId(value))
                }
            }
        }

        impl FromStr for $name {
            type Err = InvalidId;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::try_from(value.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

safe_id!(
    /// One verification run.
    RunId
);
safe_id!(
    /// One Lifeboat state directory. Scopes ownership so two installations on the
    /// same host never delete each other's resources.
    InstallId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_values_that_could_escape_a_path_or_name() {
        for bad in [
            "",
            "-a",
            "../etc",
            "a/b",
            "A",
            "a b",
            "a_b",
            &"a".repeat(65),
        ] {
            assert!(bad.parse::<RunId>().is_err(), "accepted {bad:?}");
        }
        assert!("lb-20261127-0a1b2c".parse::<RunId>().is_ok());
    }

    proptest::proptest! {
        #[test]
        fn accepted_ids_never_contain_separators(value in ".*") {
            if let Ok(id) = value.parse::<RunId>() {
                proptest::prop_assert!(!id.as_str().contains(['/', '\\', '.', '\0']));
            }
        }
    }
}
