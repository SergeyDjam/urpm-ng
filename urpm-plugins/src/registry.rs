//! Deterministic port registry.

use std::fmt;
use std::path::PathBuf;

use urpm_api::{
    Command, Downloader, Installer, Output, Resolver, RpmDb, SignatureVerifier, UrpmError,
};

use crate::discovery::{DiscoverReport, DiscoveredPlugin};
use crate::manifest::PluginManifest;

/// Kinds of plugin ports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PortKind {
    RpmDb,
    Downloader,
    Resolver,
    Installer,
    Signature,
    Format,
    Output,
    Command,
}

impl PortKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "rpmdb" => Some(Self::RpmDb),
            "download" => Some(Self::Downloader),
            "resolver" => Some(Self::Resolver),
            "installer" => Some(Self::Installer),
            "signature" => Some(Self::Signature),
            "format" => Some(Self::Format),
            "output" => Some(Self::Output),
            "command" => Some(Self::Command),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RpmDb => "rpmdb",
            Self::Downloader => "download",
            Self::Resolver => "resolver",
            Self::Installer => "installer",
            Self::Signature => "signature",
            Self::Format => "format",
            Self::Output => "output",
            Self::Command => "command",
        }
    }
}

impl fmt::Display for PortKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a plugin implementation came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginSource {
    Builtin,
    Runtime(PathBuf),
}

/// Metadata shared by all registered implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub api: String,
    pub kind: PortKind,
    pub priority: i32,
    pub source: PluginSource,
}

impl PluginInfo {
    pub fn builtin(
        name: impl Into<String>,
        version: impl Into<String>,
        kind: PortKind,
        priority: i32,
    ) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            api: urpm_api::API_VERSION.to_string(),
            kind,
            priority,
            source: PluginSource::Builtin,
        }
    }

    pub(crate) fn from_manifest(manifest: &PluginManifest, source: PluginSource) -> Option<Self> {
        Some(Self {
            name: manifest.plugin.name.clone(),
            version: manifest.plugin.version.clone(),
            api: manifest.plugin.api.clone(),
            kind: manifest.kind().ok()?,
            priority: manifest.plugin.priority,
            source,
        })
    }
}

struct Entry<T> {
    info: PluginInfo,
    value: T,
}

/// Ordered collection of implementations for one port.
pub struct PortRegistry<T> {
    port: PortKind,
    entries: Vec<Entry<T>>,
}

impl<T> PortRegistry<T> {
    pub fn new(port: PortKind) -> Self {
        Self {
            port,
            entries: Vec::new(),
        }
    }

    pub fn port(&self) -> PortKind {
        self.port
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Registers an implementation. Names must be unique per port.
    pub fn add(&mut self, info: PluginInfo, value: T) -> Result<(), UrpmError> {
        if info.kind != self.port {
            return Err(UrpmError::Plugin(format!(
                "plugin '{}' has kind '{}', expected '{}'",
                info.name, info.kind, self.port
            )));
        }
        if self
            .entries
            .iter()
            .any(|entry| entry.info.name == info.name)
        {
            return Err(UrpmError::Plugin(format!(
                "plugin '{}' is already registered for port '{}'",
                info.name, self.port
            )));
        }
        self.entries.push(Entry { info, value });
        Ok(())
    }

    /// Selects an implementation.
    ///
    /// Explicit configuration wins. Otherwise the highest priority wins; for
    /// equal priorities the first registered implementation is kept, which
    /// makes selection deterministic for a stable registration order.
    pub fn select(&self, explicit: Option<&str>) -> Result<&T, UrpmError> {
        self.select_entry(explicit).map(|entry| &entry.value)
    }

    /// Selects an implementation together with its metadata.
    pub fn select_info(&self, explicit: Option<&str>) -> Result<&PluginInfo, UrpmError> {
        self.select_entry(explicit).map(|entry| &entry.info)
    }

    fn select_entry(&self, explicit: Option<&str>) -> Result<&Entry<T>, UrpmError> {
        if let Some(name) = explicit {
            return self
                .entries
                .iter()
                .find(|entry| entry.info.name == name)
                .ok_or_else(|| {
                    UrpmError::Plugin(format!(
                        "plugin '{name}' is not registered for port '{}'",
                        self.port
                    ))
                });
        }

        let mut best: Option<&Entry<T>> = None;
        for entry in &self.entries {
            if best
                .map(|current| entry.info.priority > current.info.priority)
                .unwrap_or(true)
            {
                best = Some(entry);
            }
        }
        best.ok_or(UrpmError::NoBackend {
            port: self.port.as_str(),
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = (&PluginInfo, &T)> {
        self.entries.iter().map(|entry| (&entry.info, &entry.value))
    }

    pub fn list(&self) -> Vec<PluginInfo> {
        self.entries
            .iter()
            .map(|entry| entry.info.clone())
            .collect()
    }
}

/// Registry of all ports used by the application.
pub struct PluginRegistry {
    rpmdb: PortRegistry<Box<dyn RpmDb>>,
    downloader: PortRegistry<Box<dyn Downloader>>,
    resolver: PortRegistry<Box<dyn Resolver>>,
    installer: PortRegistry<Box<dyn Installer>>,
    signature: PortRegistry<Box<dyn SignatureVerifier>>,
    output: PortRegistry<Box<dyn Output>>,
    commands: PortRegistry<Box<dyn Command>>,
    discovered: Vec<DiscoveredPlugin>,
    warnings: Vec<String>,
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self {
            rpmdb: PortRegistry::new(PortKind::RpmDb),
            downloader: PortRegistry::new(PortKind::Downloader),
            resolver: PortRegistry::new(PortKind::Resolver),
            installer: PortRegistry::new(PortKind::Installer),
            signature: PortRegistry::new(PortKind::Signature),
            output: PortRegistry::new(PortKind::Output),
            commands: PortRegistry::new(PortKind::Command),
            discovered: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub fn register_rpmdb(
        &mut self,
        info: PluginInfo,
        value: Box<dyn RpmDb>,
    ) -> Result<(), UrpmError> {
        self.rpmdb.add(info, value)
    }

    pub fn register_downloader(
        &mut self,
        info: PluginInfo,
        value: Box<dyn Downloader>,
    ) -> Result<(), UrpmError> {
        self.downloader.add(info, value)
    }

    pub fn register_resolver(
        &mut self,
        info: PluginInfo,
        value: Box<dyn Resolver>,
    ) -> Result<(), UrpmError> {
        self.resolver.add(info, value)
    }

    pub fn register_installer(
        &mut self,
        info: PluginInfo,
        value: Box<dyn Installer>,
    ) -> Result<(), UrpmError> {
        self.installer.add(info, value)
    }

    pub fn register_signature(
        &mut self,
        info: PluginInfo,
        value: Box<dyn SignatureVerifier>,
    ) -> Result<(), UrpmError> {
        self.signature.add(info, value)
    }

    pub fn register_output(
        &mut self,
        info: PluginInfo,
        value: Box<dyn Output>,
    ) -> Result<(), UrpmError> {
        self.output.add(info, value)
    }

    pub fn register_command(
        &mut self,
        info: PluginInfo,
        value: Box<dyn Command>,
    ) -> Result<(), UrpmError> {
        self.commands.add(info, value)
    }

    pub fn rpmdb(&self, explicit: Option<&str>) -> Result<&dyn RpmDb, UrpmError> {
        Ok(&**self.rpmdb.select(explicit)?)
    }

    pub fn downloader(&self, explicit: Option<&str>) -> Result<&dyn Downloader, UrpmError> {
        Ok(&**self.downloader.select(explicit)?)
    }

    pub fn resolver(&self, explicit: Option<&str>) -> Result<&dyn Resolver, UrpmError> {
        Ok(&**self.resolver.select(explicit)?)
    }

    pub fn installer(&self, explicit: Option<&str>) -> Result<&dyn Installer, UrpmError> {
        Ok(&**self.installer.select(explicit)?)
    }

    pub fn signature(&self, explicit: Option<&str>) -> Result<&dyn SignatureVerifier, UrpmError> {
        Ok(&**self.signature.select(explicit)?)
    }

    pub fn output(&self, explicit: Option<&str>) -> Result<&dyn Output, UrpmError> {
        Ok(&**self.output.select(explicit)?)
    }

    /// Finds a command by name or alias in registration order.
    pub fn command(&self, name: &str) -> Result<&dyn Command, UrpmError> {
        for (_, command) in self.commands.iter() {
            if command.name() == name || command.aliases().contains(&name) {
                return Ok(&**command);
            }
        }
        Err(UrpmError::NotFound(format!("command '{name}'")))
    }

    /// Adds validated runtime-discovered plugins and their warnings.
    pub fn add_discovery(&mut self, report: DiscoverReport) {
        self.discovered.extend(report.plugins);
        self.warnings.extend(report.warnings);
    }

    pub fn discovered(&self) -> &[DiscoveredPlugin] {
        &self.discovered
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Metadata for built-in and discovered plugins, in deterministic order.
    pub fn list(&self) -> Vec<PluginInfo> {
        let mut plugins = Vec::new();
        for registry in [
            self.rpmdb.list(),
            self.downloader.list(),
            self.resolver.list(),
            self.installer.list(),
            self.signature.list(),
            self.output.list(),
            self.commands.list(),
        ] {
            plugins.extend(registry);
        }
        for discovered in &self.discovered {
            if let Some(info) =
                PluginInfo::from_manifest(&discovered.manifest, discovered.source.clone())
            {
                plugins.push(info);
            }
        }
        plugins.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| b.priority.cmp(&a.priority))
        });
        plugins
    }

    /// Registers the transitional read-only RPMDB adapter.
    #[cfg(feature = "db-rpmcli")]
    pub fn register_builtin_db_rpmcli(&mut self) -> Result<(), UrpmError> {
        self.register_rpmdb(
            PluginInfo::builtin("db-rpmcli", "0.1.0", PortKind::RpmDb, 10),
            Box::new(urpm_db_rpmcli::RpmCliDb::new()),
        )
    }

    #[cfg(feature = "db-rpmcli")]
    pub fn with_builtin_db_rpmcli(mut self) -> Result<Self, UrpmError> {
        self.register_builtin_db_rpmcli()?;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urpm_api::{CommandEnv, ExitCode};

    struct Echo {
        name: &'static str,
        aliases: &'static [&'static str],
    }

    impl Command for Echo {
        fn name(&self) -> &'static str {
            self.name
        }

        fn aliases(&self) -> &'static [&'static str] {
            self.aliases
        }

        fn run(&self, _env: &dyn CommandEnv, _args: &[String]) -> Result<ExitCode, UrpmError> {
            Ok(ExitCode::SUCCESS)
        }
    }

    fn info(name: &str, priority: i32) -> PluginInfo {
        PluginInfo::builtin(name, "0.1.0", PortKind::RpmDb, priority)
    }

    #[test]
    fn priority_selects_highest_and_ties_keep_first() {
        let mut registry = PortRegistry::new(PortKind::RpmDb);
        registry.add(info("low", 10), 1).unwrap();
        registry.add(info("high", 100), 2).unwrap();
        registry.add(info("tie", 100), 3).unwrap();

        assert_eq!(*registry.select(None).unwrap(), 2);
        assert_eq!(*registry.select(Some("low")).unwrap(), 1);
        assert!(registry.select(Some("missing")).is_err());
    }

    #[test]
    fn empty_port_reports_no_backend() {
        let registry: PortRegistry<u32> = PortRegistry::new(PortKind::Downloader);
        let err = registry.select(None).unwrap_err();
        assert!(matches!(err, UrpmError::NoBackend { port: "download" }));
    }

    #[test]
    fn rejects_duplicate_names_and_wrong_kinds() {
        let mut registry = PortRegistry::new(PortKind::RpmDb);
        registry.add(info("db", 1), 1).unwrap();
        assert!(registry.add(info("db", 2), 2).is_err());

        let wrong = PluginInfo::builtin("dl", "0.1.0", PortKind::Downloader, 1);
        assert!(registry.add(wrong, 3).is_err());
    }

    #[test]
    fn command_lookup_supports_aliases() {
        let mut registry = PluginRegistry::new();
        registry
            .register_command(
                PluginInfo::builtin("install", "0.1.0", PortKind::Command, 1),
                Box::new(Echo {
                    name: "install",
                    aliases: &["i"],
                }),
            )
            .unwrap();
        registry
            .register_command(
                PluginInfo::builtin("query", "0.1.0", PortKind::Command, 1),
                Box::new(Echo {
                    name: "query",
                    aliases: &["q"],
                }),
            )
            .unwrap();

        assert_eq!(registry.command("install").unwrap().name(), "install");
        assert_eq!(registry.command("i").unwrap().name(), "install");
        assert_eq!(registry.command("q").unwrap().name(), "query");
        assert!(registry.command("missing").is_err());
    }

    #[test]
    fn list_is_sorted_by_kind_and_name() {
        let mut registry = PluginRegistry::new();
        registry
            .register_command(
                PluginInfo::builtin("query", "0.1.0", PortKind::Command, 1),
                Box::new(Echo {
                    name: "query",
                    aliases: &[],
                }),
            )
            .unwrap();
        registry
            .register_command(
                PluginInfo::builtin("install", "0.1.0", PortKind::Command, 1),
                Box::new(Echo {
                    name: "install",
                    aliases: &[],
                }),
            )
            .unwrap();

        let plugins = registry.list();
        let names: Vec<&str> = plugins.iter().map(|info| info.name.as_str()).collect();
        assert_eq!(names, ["install", "query"]);
    }

    #[cfg(feature = "db-rpmcli")]
    #[test]
    fn feature_registers_rpmcli_backend() {
        let mut registry = PluginRegistry::new();
        registry.register_builtin_db_rpmcli().unwrap();
        assert!(registry.rpmdb(None).is_ok());
        assert!(registry.list().iter().any(|info| info.name == "db-rpmcli"));
    }
}
