//! Runtime plugin discovery.
//!
//! Discovery validates `plugin.toml` manifests and records shared libraries.
//! It deliberately does not `dlopen` them yet; the ABI loader is a separate
//! stage. Invalid or incompatible plugins are reported as warnings and skipped.

use std::fs;
use std::path::{Path, PathBuf};

use crate::manifest::PluginManifest;
use crate::registry::{PluginInfo, PluginSource};

/// Validated runtime plugin candidate.
#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    pub manifest: PluginManifest,
    pub source: PluginSource,
    pub library: PathBuf,
    pub path: PathBuf,
}

impl DiscoveredPlugin {
    pub fn info(&self) -> Option<PluginInfo> {
        PluginInfo::from_manifest(&self.manifest, self.source.clone())
    }
}

/// Result of scanning one plugin directory.
#[derive(Debug, Clone, Default)]
pub struct DiscoverReport {
    pub plugins: Vec<DiscoveredPlugin>,
    pub warnings: Vec<String>,
}

/// Backwards-friendly name used by callers.
pub type DiscoveryReport = DiscoverReport;

/// Scans a directory for plugin candidates.
pub fn discover(dir: &Path) -> DiscoverReport {
    let mut report = DiscoverReport::default();
    if !dir.exists() {
        return report;
    }
    if !dir.is_dir() {
        report
            .warnings
            .push(format!("plugin path {} is not a directory", dir.display()));
        return report;
    }

    let mut entries = match fs::read_dir(dir) {
        Ok(entries) => entries.filter_map(|entry| entry.ok()).collect::<Vec<_>>(),
        Err(err) => {
            report.warnings.push(format!(
                "cannot read plugin directory {}: {err}",
                dir.display()
            ));
            return report;
        }
    };
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            discover_dir(&path, &mut report);
        } else if is_library(&path) {
            discover_flat_library(&path, &mut report);
        }
    }

    report
        .plugins
        .sort_by(|a, b| a.manifest.plugin.name.cmp(&b.manifest.plugin.name));
    report
}

fn discover_dir(dir: &Path, report: &mut DiscoverReport) {
    let manifest_path = dir.join("plugin.toml");
    if !manifest_path.is_file() {
        if find_library(dir).is_some() {
            report.warnings.push(format!(
                "plugin library in {} has no plugin.toml",
                dir.display()
            ));
        }
        return;
    }

    let Some(library) = find_library(dir) else {
        report
            .warnings
            .push(format!("plugin {} has no shared library", dir.display()));
        return;
    };

    add_candidate(&manifest_path, &library, dir, report);
}

fn discover_flat_library(library: &Path, report: &mut DiscoverReport) {
    let manifest_path = library.with_extension("toml");
    if !manifest_path.is_file() {
        report.warnings.push(format!(
            "plugin library {} has no manifest {}",
            library.display(),
            manifest_path.display()
        ));
        return;
    }
    let path = library.parent().unwrap_or_else(|| Path::new("."));
    add_candidate(&manifest_path, library, path, report);
}

fn add_candidate(manifest_path: &Path, library: &Path, path: &Path, report: &mut DiscoverReport) {
    let manifest = match PluginManifest::load(manifest_path) {
        Ok(manifest) => manifest,
        Err(err) => {
            report.warnings.push(err.to_string());
            return;
        }
    };

    if report
        .plugins
        .iter()
        .any(|plugin| plugin.manifest.plugin.name == manifest.plugin.name)
    {
        report.warnings.push(format!(
            "duplicate plugin '{}' in {} is ignored",
            manifest.plugin.name,
            path.display()
        ));
        return;
    }

    report.plugins.push(DiscoveredPlugin {
        manifest,
        source: PluginSource::Runtime(library.to_path_buf()),
        library: library.to_path_buf(),
        path: path.to_path_buf(),
    });
}

fn find_library(dir: &Path) -> Option<PathBuf> {
    let mut libraries: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_library(path))
        .collect();
    libraries.sort();
    libraries.into_iter().next()
}

fn is_library(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("so")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("urpm-plugins-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, content: &str) -> PathBuf {
            let path = self.0.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn manifest(name: &str, api: &str, kind: &str) -> String {
        format!(
            r#"
[plugin]
name = "{name}"
version = "0.1.0"
api = "{api}"
kind = "{kind}"
priority = 100

[capabilities]
{kind} = ["test"]
"#
        )
    }

    #[test]
    fn discovers_valid_directory_plugin() {
        let dir = TempDir::new();
        dir.write("db-test/plugin.toml", &manifest("db-test", "1", "rpmdb"));
        dir.write("db-test/libdb_test.so", "");
        dir.write("other.txt", "");

        let report = discover(dir.path());
        assert_eq!(report.plugins.len(), 1);
        assert_eq!(report.plugins[0].manifest.plugin.name, "db-test");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn discovers_flat_library_layout() {
        let dir = TempDir::new();
        dir.write("dltest.toml", &manifest("dl-test", "1", "download"));
        dir.write("dltest.so", "");

        let report = discover(dir.path());
        assert_eq!(report.plugins.len(), 1);
        assert_eq!(report.plugins[0].manifest.plugin.name, "dl-test");
    }

    #[test]
    fn reports_missing_manifest_and_library() {
        let dir = TempDir::new();
        dir.write("orphan/liborphan.so", "");
        dir.write("no-lib/plugin.toml", &manifest("no-lib", "1", "rpmdb"));

        let report = discover(dir.path());
        assert!(report.plugins.is_empty());
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("no plugin.toml")));
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("no shared library")));
    }

    #[test]
    fn rejects_incompatible_api_and_bad_toml() {
        let dir = TempDir::new();
        dir.write("bad-api/plugin.toml", &manifest("bad-api", "2", "rpmdb"));
        dir.write("bad-api/libbad_api.so", "");
        dir.write("bad-toml/plugin.toml", "not = [valid");
        dir.write("bad-toml/libbad_toml.so", "");

        let report = discover(dir.path());
        assert!(report.plugins.is_empty());
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("requires API")));
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("invalid manifest")));
    }

    #[test]
    fn duplicate_names_are_ignored() {
        let dir = TempDir::new();
        dir.write("one/plugin.toml", &manifest("dup", "1", "rpmdb"));
        dir.write("one/libone.so", "");
        dir.write("two/plugin.toml", &manifest("dup", "1", "rpmdb"));
        dir.write("two/libtwo.so", "");

        let report = discover(dir.path());
        assert_eq!(report.plugins.len(), 1);
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("duplicate plugin")));
    }
}
