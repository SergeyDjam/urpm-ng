//! Configuration errors.

use std::path::PathBuf;

use urpm_api::UrpmError;

/// Failure while loading or parsing configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("i/o error reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("syntax error in {file}:{line}: {message}")]
    Syntax {
        file: String,
        line: usize,
        message: String,
    },

    #[error("medium `{0}' is defined twice, aborting")]
    DuplicateMedium(String),

    #[error("invalid pattern `{pattern}': {message}")]
    InvalidPattern { pattern: String, message: String },
}

impl ConfigError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

impl From<ConfigError> for UrpmError {
    fn from(value: ConfigError) -> Self {
        UrpmError::Config(value.to_string())
    }
}
