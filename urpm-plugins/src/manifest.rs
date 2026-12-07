//! `plugin.toml` manifest parsing and API compatibility checks.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::registry::PortKind;

/// A parsed plugin manifest.
#[derive(Debug, Clone, Deserialize)]
pub struct PluginManifest {
    pub plugin: PluginSection,
    #[serde(default)]
    pub capabilities: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub requires: RequiresSection,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PluginSection {
    pub name: String,
    pub version: String,
    pub api: String,
    pub kind: String,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RequiresSection {
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
}

impl PluginManifest {
    /// Parses manifest text.
    pub fn parse(input: &str) -> Result<Self, ManifestError> {
        let manifest: Self = toml::from_str(input).map_err(|err| ManifestError::Parse {
            path: None,
            message: err.to_string(),
        })?;
        manifest.validate(None)?;
        Ok(manifest)
    }

    /// Loads and validates a manifest file.
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let text = fs::read_to_string(path).map_err(|err| ManifestError::Io {
            path: path.to_path_buf(),
            source: err,
        })?;
        let manifest: Self = toml::from_str(&text).map_err(|err| ManifestError::Parse {
            path: Some(path.to_path_buf()),
            message: err.to_string(),
        })?;
        manifest.validate(Some(path))?;
        Ok(manifest)
    }

    pub fn kind(&self) -> Result<PortKind, ManifestError> {
        PortKind::parse(&self.plugin.kind).ok_or_else(|| ManifestError::InvalidKind {
            path: None,
            kind: self.plugin.kind.clone(),
        })
    }

    fn validate(&self, path: Option<&Path>) -> Result<(), ManifestError> {
        if self.plugin.name.trim().is_empty() {
            return Err(ManifestError::MissingField {
                path: path.map(Path::to_path_buf),
                field: "plugin.name",
            });
        }
        if self.plugin.version.trim().is_empty() {
            return Err(ManifestError::MissingField {
                path: path.map(Path::to_path_buf),
                field: "plugin.version",
            });
        }
        if self.plugin.kind.trim().is_empty() {
            return Err(ManifestError::MissingField {
                path: path.map(Path::to_path_buf),
                field: "plugin.kind",
            });
        }
        if PortKind::parse(&self.plugin.kind).is_none() {
            return Err(ManifestError::InvalidKind {
                path: path.map(Path::to_path_buf),
                kind: self.plugin.kind.clone(),
            });
        }
        if !is_api_compatible(&self.plugin.api) {
            return Err(ManifestError::ApiMismatch {
                path: path.map(Path::to_path_buf),
                required: self.plugin.api.clone(),
                expected: urpm_api::API_VERSION.to_string(),
            });
        }
        Ok(())
    }
}

/// Returns `true` when the plugin's major API version matches `urpm-api`.
pub fn is_api_compatible(required: &str) -> bool {
    let required = required.trim();
    let Some(required_major) = required
        .split('.')
        .next()
        .and_then(|v| v.parse::<u32>().ok())
    else {
        return false;
    };
    let expected_major = urpm_api::API_VERSION
        .split('.')
        .next()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    required_major == expected_major
}

/// Manifest parsing failure.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("cannot read manifest {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid manifest{}: {message}", path_suffix(path))]
    Parse {
        path: Option<PathBuf>,
        message: String,
    },

    #[error("manifest{} is missing field `{field}`", path_suffix(path))]
    MissingField {
        path: Option<PathBuf>,
        field: &'static str,
    },

    #[error(
        "manifest{} declares unsupported plugin kind `{kind}`",
        path_suffix(path)
    )]
    InvalidKind { path: Option<PathBuf>, kind: String },

    #[error(
        "manifest{} requires API `{required}', urpm-api is `{expected}'",
        path_suffix(path)
    )]
    ApiMismatch {
        path: Option<PathBuf>,
        required: String,
        expected: String,
    },
}

fn path_suffix(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|path| format!(" {}", path.display()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
[plugin]
name = "db-bdb"
version = "0.1.0"
api = "1"
kind = "rpmdb"
priority = 100

[capabilities]
rpmdb = ["bdb"]

[requires]
os = "rosa2016.1"
features = []
"#;

    #[test]
    fn parses_valid_manifest() {
        let manifest = PluginManifest::parse(VALID).unwrap();
        assert_eq!(manifest.plugin.name, "db-bdb");
        assert_eq!(manifest.plugin.priority, 100);
        assert_eq!(manifest.kind().unwrap(), PortKind::RpmDb);
        assert_eq!(manifest.capabilities["rpmdb"], ["bdb"]);
        assert_eq!(manifest.requires.os.as_deref(), Some("rosa2016.1"));
    }

    #[test]
    fn rejects_incompatible_api_and_kind() {
        let api = VALID.replace("api = \"1\"", "api = \"2\"");
        assert!(matches!(
            PluginManifest::parse(&api),
            Err(ManifestError::ApiMismatch { .. })
        ));

        let kind = VALID.replace("kind = \"rpmdb\"", "kind = \"unknown\"");
        assert!(matches!(
            PluginManifest::parse(&kind),
            Err(ManifestError::InvalidKind { .. })
        ));
    }

    #[test]
    fn rejects_missing_fields() {
        let missing = VALID.replace("name = \"db-bdb\"\n", "");
        assert!(matches!(
            PluginManifest::parse(&missing),
            Err(ManifestError::Parse { .. })
        ));
    }

    #[test]
    fn api_major_must_match() {
        assert!(is_api_compatible("1"));
        assert!(is_api_compatible("1.0.0"));
        assert!(!is_api_compatible("2"));
        assert!(!is_api_compatible(""));
        assert!(!is_api_compatible("x"));
    }
}
