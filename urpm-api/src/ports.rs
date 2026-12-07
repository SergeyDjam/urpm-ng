//! Ports (traits) implemented by plugins.
//!
//! Every port is object-safe: the domain stores `Box<dyn Port>` and never sees
//! concrete adapter types.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::types::{
    AutoSelectRequest, Dep, ExitCode, FetchOutcome, FetchRequest, InstallOptions, InstallPlan,
    InstallReport, InstalledPkg, Media, ResolveRequest, SignatureReport, TransportCapabilities,
    TxPlan,
};

/// RPMDB open mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbMode {
    ReadOnly,
    ReadWrite,
}

/// Read/write port for the installed-package database.
pub trait RpmDb: Send + Sync {
    /// Opens the database at the given RPMDB directory.
    ///
    /// The registry returns `UrpmError::NoBackend` when the port is not
    /// registered; the plugin returns `UrpmError::RpmDb` on open failure.
    fn open(&self, path: &Path, mode: DbMode) -> Result<Box<dyn RpmDbConn>>;
}

/// Open RPMDB connection.
///
/// Implementations must release locks in `Drop`, including on error paths.
pub trait RpmDbConn: Send + Sync {
    /// Finds installed packages by exact name.
    fn find_by_name(&self, name: &str) -> Result<Vec<InstalledPkg>>;

    /// Finds an installed package by exact NEVRA.
    fn find_by_nevra(&self, nevra: &str) -> Result<Option<InstalledPkg>>;

    /// Iterates over all installed packages.
    fn iter_installed(&self, cb: &mut dyn FnMut(&InstalledPkg)) -> Result<()>;

    /// Returns packages that own the given file.
    fn file_providers(&self, path: &str) -> Result<Vec<InstalledPkg>>;

    /// Returns the full file list of one installed package.
    ///
    /// Backends that have full headers can return the cached data; adapters
    /// that only keep a shallow snapshot may query the database.
    fn files_of(&self, package: &InstalledPkg) -> Result<Vec<String>> {
        Ok(package.files.clone())
    }

    /// Returns installed packages that provide the given capability.
    fn what_provides(&self, capability: &str) -> Result<Vec<InstalledPkg>>;

    /// Returns full requires, provides, and files for one installed package.
    ///
    /// Backends that only have a shallow snapshot may return the cached data.
    fn details_of(&self, package: &InstalledPkg) -> Result<(Vec<Dep>, Vec<Dep>, Vec<String>)> {
        Ok((
            package.requires.clone(),
            package.provides.clone(),
            package.files.clone(),
        ))
    }

    /// Returns file-derived shared-library capabilities grouped by package name.
    ///
    /// Backends that cannot enumerate files may return an empty list.
    fn file_capabilities(&self) -> Result<Vec<(String, Vec<String>)>> {
        Ok(Vec::new())
    }

    /// Returns `true` when the connection is opened for writing.
    fn is_writable(&self) -> bool;
}

/// Physical download transport port.
///
/// Policy (queue, retries, resume, checksums, atomic writes) lives in
/// `urpm-download`; the transport only moves bytes.
pub trait Downloader: Send + Sync {
    fn fetch(&self, req: &FetchRequest, progress: &mut dyn ProgressSink) -> Result<FetchOutcome>;

    fn capabilities(&self) -> TransportCapabilities;
}

/// Dependency resolver port.
pub trait Resolver: Send + Sync {
    /// Resolves explicitly requested names/NEVRA.
    fn resolve(&self, req: &ResolveRequest<'_>) -> Result<TxPlan>;

    /// Selects updates for installed packages.
    fn auto_select(&self, req: &AutoSelectRequest<'_>) -> Result<TxPlan>;
}

/// Package signature verification port.
pub trait SignatureVerifier: Send + Sync {
    /// Verifies signatures for one package file.
    ///
    /// `key_ids` comes from the medium configuration; an implementation may
    /// require at least one trusted key when the list is non-empty.
    fn verify(&self, path: &Path, key_ids: &[String]) -> Result<SignatureReport>;
}

/// Transaction execution port.
pub trait Installer: Send + Sync {
    /// Validates and prepares a plan without modifying the system.
    fn plan(&self, plan: &TxPlan, opts: &InstallOptions) -> Result<InstallPlan>;

    /// Executes a prepared plan.
    fn execute(&self, plan: &InstallPlan, progress: &mut dyn ProgressSink)
        -> Result<InstallReport>;
}

/// Progress sink.
pub trait ProgressSink {
    fn start(&mut self, label: &str, total: Option<u64>);
    fn advance(&mut self, bytes: u64);
    fn finish(&mut self);
}

/// User-facing output.
///
/// An implementation may write to stdout, a test buffer, or a file without
/// changing domain code.
pub trait Output: Send + Sync {
    fn line(&self, text: &str);
    fn info(&self, text: &str);
    fn warn(&self, text: &str);
    fn error(&self, text: &str);
}

/// Read-only access to the single `AppConfig`.
///
/// Commands never re-read configuration files.
pub trait ConfigView {
    fn global(&self, key: &str) -> Option<&str>;
    fn media(&self) -> &[Media];
    fn skip_patterns(&self) -> &[String];
    fn prefer_patterns(&self) -> &[String];
    fn inst_patterns(&self) -> &[String];
    fn rpmdb_path(&self) -> &Path;
    fn root(&self) -> Option<&Path>;
    fn config_path(&self) -> Option<&PathBuf>;
}

/// Command environment.
pub trait CommandEnv {
    fn config(&self) -> &dyn ConfigView;
    fn output(&self) -> &dyn Output;
    fn debug(&self) -> bool;
}

/// CLI command port.
///
/// A command receives already parsed arguments and the shared environment; it
/// does not parse configuration or open databases outside the ports.
pub trait Command: Send + Sync {
    fn name(&self) -> &'static str;

    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }

    fn run(&self, env: &dyn CommandEnv, args: &[String]) -> Result<ExitCode>;
}

/// Registry helper: default plugin directories.
pub fn default_plugin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("URPM_PLUGIN_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    dirs.push(PathBuf::from("/usr/lib/urpm-ng/plugins"));
    dirs
}

/// Candidate stub for domain tests.
#[cfg(test)]
pub(crate) fn sample_package(name: &str) -> crate::types::PackageMeta {
    use crate::types::{Dep, Evr, Nevra, PackageMeta, PkgId};

    let nevra = Nevra::new(name, Evr::new(0, "1.0", "1"), "x86_64");
    PackageMeta {
        id: PkgId::from(nevra.clone()),
        nevra,
        media: "Core".into(),
        size: 1024,
        group: None,
        disttag: None,
        distepoch: None,
        summary: String::new(),
        description: String::new(),
        requires: vec![Dep::requires("rpmlib(CompressedFileNames)")],
        provides: vec![Dep::provides(name)],
        conflicts: Vec::new(),
        obsoletes: Vec::new(),
        files: Vec::new(),
    }
}

/// Object-safety checks are performed at compile time.
#[cfg(test)]
mod tests {
    use super::*;

    fn _rpmdb_is_object_safe(_: &dyn RpmDb) {}
    fn _downloader_is_object_safe(_: &dyn Downloader) {}
    fn _resolver_is_object_safe(_: &dyn Resolver) {}
    fn _installer_is_object_safe(_: &dyn Installer) {}
    fn _command_is_object_safe(_: &dyn Command) {}

    #[test]
    fn port_traits_are_object_safe() {
        // This test exists to compile the signatures above.
        let pkg = super::sample_package("nano");
        assert_eq!(pkg.name(), "nano");
    }
}
