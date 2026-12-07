//! Plugin manifests, runtime discovery, and deterministic port selection.
//!
//! Built-in plugins are registered explicitly (optionally behind cargo
//! features). Runtime plugins are discovered from directories containing a
//! `plugin.toml` manifest and a shared library; loading the shared library is
//! a later stage, but manifest validation and selection rules are enforced now.

pub mod backend;
pub mod discovery;
pub mod manifest;
pub mod registry;

pub use backend::{detect_file, detect_rpmdb, BackendDetection, BackendError, BackendKind};
pub use discovery::{discover, DiscoverReport, DiscoveredPlugin, DiscoveryReport};
pub use manifest::{is_api_compatible, ManifestError, PluginManifest};
pub use registry::{PluginInfo, PluginRegistry, PluginSource, PortKind, PortRegistry};
