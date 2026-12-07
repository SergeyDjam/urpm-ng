//! Ports and shared types for `urpm-ng`.
//!
//! This crate does not depend on adapters or C libraries. The domain declares
//! its interfaces here and plugins (`plugins/*`) implement them. Dependency
//! direction: `urpm-cli` -> domain -> `urpm-api`, `plugins/*` -> `urpm-api`.

pub mod error;
pub mod ports;
pub mod types;

pub use error::{Result, UrpmError};
pub use ports::{
    Command, CommandEnv, ConfigView, DbMode, Downloader, Installer, Output, ProgressSink, Resolver,
    RpmDb, RpmDbConn, SignatureVerifier,
};
pub use types::*;

/// `urpm-api` contract version used to validate plugin manifests.
pub const API_VERSION: &str = "1.0.0";
