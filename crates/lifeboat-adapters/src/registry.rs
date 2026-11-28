//! Available adapters.

use std::path::Path;

use crate::{AdapterError, Manifest};

const BUILTIN: &[(&str, &str)] = &[
    (
        "builtin:immich",
        include_str!("../../../adapters/immich/adapter.toml"),
    ),
    (
        "builtin:paperless-ngx",
        include_str!("../../../adapters/paperless/adapter.toml"),
    ),
];

/// Built-in plus user-supplied adapters.
#[derive(Debug, Clone)]
pub struct Registry {
    manifests: Vec<(String, Manifest)>,
}

impl Registry {
    /// The adapters shipped with Lifeboat.
    pub fn builtin() -> Result<Self, AdapterError> {
        let manifests = BUILTIN
            .iter()
            .map(|(origin, text)| Ok(((*origin).to_owned(), Manifest::parse(text, origin)?)))
            .collect::<Result<_, AdapterError>>()?;
        Ok(Self { manifests })
    }

    /// Adds a manifest file. IDs must be unique, so a file cannot silently
    /// replace a built-in adapter.
    pub fn add_file(&mut self, path: &Path) -> Result<(), AdapterError> {
        let origin = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|source| AdapterError::Read {
            path: origin.clone(),
            source,
        })?;
        let manifest = Manifest::parse(&text, &origin)?;
        if self.get(&manifest.id).is_some() {
            return Err(AdapterError::Invalid {
                origin,
                reason: format!("adapter id {:?} already exists", manifest.id),
            });
        }
        self.manifests.push((origin, manifest));
        Ok(())
    }

    /// Looks an adapter up by ID.
    pub fn get(&self, id: &str) -> Option<&Manifest> {
        self.iter().map(|(_, m)| m).find(|m| m.id == id)
    }

    /// `(origin, manifest)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Manifest)> {
        self.manifests.iter().map(|(o, m)| (o.as_str(), m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_manifest_is_valid_and_honestly_labelled() {
        let registry = Registry::builtin().unwrap();
        assert!(registry.get("paperless-ngx").is_some());
        assert!(registry.get("immich").is_some());
        for (_, manifest) in registry.iter() {
            assert_eq!(
                manifest.maturity,
                crate::Maturity::Experimental,
                "{} must not claim validation without published evidence",
                manifest.id
            );
        }
    }

    #[test]
    fn the_documented_example_adapter_loads() {
        let text = include_str!("../../../examples/adapter.example.toml");
        Manifest::parse(text, "example").unwrap();
    }

    #[test]
    fn third_party_adapters_cannot_read_host_secrets() {
        let text = "schema=1\nid='x'\nname='x'\nmaturity='experimental'\nrepositories=['x']\n\
                    [[http]]\nid='h'\nservice='@'\nport=1\npath='/'\n\
                    headers_from_env={A='HOME'}";
        assert!(Manifest::parse(text, "t").is_err());
    }
}
