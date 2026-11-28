//! Lenient application version parsing.
//!
//! Image tags are not reliably semantic versions (`16-alpine`, `v1.132.3`,
//! `2.20`). Parsing is therefore best-effort, and an unparseable tag yields
//! `None` so callers report "unknown" instead of guessing.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

/// A `major[.minor[.patch]]` version. Missing components compare as zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Version {
    /// Major component.
    pub major: u64,
    /// Minor component.
    pub minor: u64,
    /// Patch component.
    pub patch: u64,
}

impl Version {
    /// Builds a version from its components.
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parses the leading numeric version of a tag, ignoring a `v` prefix and
    /// any `-suffix`. Returns `None` for floating tags such as `latest`.
    pub fn parse(tag: &str) -> Option<Self> {
        let tag = tag.strip_prefix('v').unwrap_or(tag);
        let numeric = tag.split(['-', '+', '_']).next()?;
        let mut parts = [0u64; 3];
        let mut count = 0;
        for piece in numeric.split('.') {
            if count == 3 {
                return None;
            }
            if piece.is_empty() || !piece.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            parts[count] = piece.parse().ok()?;
            count += 1;
        }
        (count > 0).then(|| Self::new(parts[0], parts[1], parts[2]))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_tag_shapes() {
        assert_eq!(Version::parse("v1.132.3"), Some(Version::new(1, 132, 3)));
        assert_eq!(Version::parse("16-alpine"), Some(Version::new(16, 0, 0)));
        assert_eq!(Version::parse("2.20.15"), Some(Version::new(2, 20, 15)));
    }

    #[test]
    fn refuses_to_guess_floating_or_odd_tags() {
        for tag in ["latest", "stable", "release", "", "v", "1..2", "1.2.3.4"] {
            assert_eq!(Version::parse(tag), None, "{tag:?}");
        }
    }

    #[test]
    fn orders_numerically_not_lexically() {
        assert!(Version::new(1, 9, 0) < Version::new(1, 10, 0));
    }
}
