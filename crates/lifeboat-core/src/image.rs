//! Container image references.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::version::Version;

/// A parsed `[registry/]repository[:tag][@digest]` reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    /// Repository including any registry host, e.g. `ghcr.io/immich-app/immich-server`.
    pub repository: String,
    /// Tag, when present.
    pub tag: Option<String>,
    /// `sha256:...` digest, when present.
    pub digest: Option<String>,
}

/// An image reference that cannot be safely passed to the runtime.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid image reference {0:?}")]
pub struct InvalidImageRef(pub String);

impl ImageRef {
    /// Parses a reference, rejecting whitespace, control characters and a
    /// leading `-` that a command line could read as an option.
    pub fn parse(input: &str) -> Result<Self, InvalidImageRef> {
        let err = || InvalidImageRef(input.to_owned());
        if input.is_empty()
            || input.len() > 512
            || input.starts_with('-')
            || !input
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "./_-:@".contains(c))
        {
            return Err(err());
        }
        let (name, digest) = match input.split_once('@') {
            Some((name, digest)) => {
                if !digest.starts_with("sha256:") {
                    return Err(err());
                }
                (name, Some(digest.to_owned()))
            }
            None => (input, None),
        };
        // A colon is a tag separator only after the last slash; before it, it is
        // a registry port.
        let last_slash = name.rfind('/').map_or(0, |i| i + 1);
        let (repository, tag) = match name[last_slash..].find(':') {
            Some(i) => {
                let split = last_slash + i;
                (&name[..split], Some(name[split + 1..].to_owned()))
            }
            None => (name, None),
        };
        if repository.is_empty() || tag.as_deref() == Some("") {
            return Err(err());
        }
        Ok(Self {
            repository: repository.to_owned(),
            tag,
            digest,
        })
    }

    /// The version encoded in the tag, if the tag encodes one.
    pub fn version(&self) -> Option<Version> {
        self.tag.as_deref().and_then(Version::parse)
    }

    /// Repository with Docker Hub's implicit prefixes removed, so that
    /// `docker.io/library/postgres` and `postgres` compare equal.
    pub fn normalized_repository(&self) -> &str {
        let repo = self.repository.as_str();
        let repo = repo
            .strip_prefix("docker.io/")
            .or_else(|| repo.strip_prefix("index.docker.io/"))
            .unwrap_or(repo);
        repo.strip_prefix("library/").unwrap_or(repo)
    }
}

impl fmt::Display for ImageRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repository)?;
        if let Some(tag) = &self.tag {
            write!(f, ":{tag}")?;
        }
        if let Some(digest) = &self.digest {
            write!(f, "@{digest}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_registry_port_from_tag() {
        let r = ImageRef::parse("registry.local:5000/app:2.0").unwrap();
        assert_eq!(r.repository, "registry.local:5000/app");
        assert_eq!(r.tag.as_deref(), Some("2.0"));
        let r = ImageRef::parse("registry.local:5000/app").unwrap();
        assert_eq!(r.tag, None);
    }

    #[test]
    fn rejects_option_and_whitespace_injection() {
        for bad in ["-v", "a b", "a;rm", "", "app:", "app@md5:abc", "$(x)"] {
            assert!(ImageRef::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn normalizes_docker_hub_names() {
        let r = ImageRef::parse("docker.io/library/postgres:16").unwrap();
        assert_eq!(r.normalized_repository(), "postgres");
    }

    proptest::proptest! {
        #[test]
        fn parse_then_display_round_trips(input in "[a-z0-9./_:-]{1,60}") {
            if let Ok(parsed) = ImageRef::parse(&input) {
                proptest::prop_assert_eq!(parsed.to_string(), input);
            }
        }
    }
}
