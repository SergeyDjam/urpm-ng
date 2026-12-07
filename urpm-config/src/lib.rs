//! Configuration model for `urpm-ng`.
//!
//! Parses `urpmi.cfg`, `urpmicfg.d/*.cfg`, and the policy lists
//! (`skip.list`, `prefer.list`, `inst.list`). The configuration is loaded
//! once into [`AppConfig`] and shared through the `ConfigView` port.

pub mod config;
pub mod error;
pub mod lists;
pub mod substitutions;

pub use config::{add_media, remove_media, AppConfig, LoadOptions, UrpmiConfig};
pub use error::ConfigError;
pub use lists::PatternSet;
pub use substitutions::Substitutions;
