//! Domain and port errors.

use std::path::PathBuf;

/// Common `urpm-ng` error.
///
/// Variants are grouped by source so the CLI can map them to exit codes without
/// parsing message strings.
#[derive(Debug, thiserror::Error)]
pub enum UrpmError {
    #[error("no backend for port '{port}'")]
    NoBackend { port: &'static str },

    #[error("RPM database error: {0}")]
    RpmDb(String),

    #[error("unknown RPM database backend at {path}: {evidence}")]
    BackendUnknown { path: PathBuf, evidence: String },

    #[error("dependency resolution failed: {0}")]
    Resolution(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("media error ({media}): {message}")]
    Media { media: String, message: String },

    #[error("download failed for {url}: {message}")]
    Download { url: String, message: String },

    #[error("checksum mismatch for {path}: expected {expected}, got {actual}")]
    Checksum {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("transaction failed: {0}")]
    Transaction(String),

    #[error("signature verification failed: {0}")]
    Signature(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("cancelled by user")]
    Cancelled,

    #[error("plugin error: {0}")]
    Plugin(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenient result alias.
pub type Result<T> = std::result::Result<T, UrpmError>;
