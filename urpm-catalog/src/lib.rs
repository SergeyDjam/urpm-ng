//! Package catalog assembled from synthesis metadata and the RPMDB port.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use urpm_api::{
    ConfigView, DbMode, Dep, DepKind, DepOp, Evr, InstalledPkg, Media, Nevra, PackageMeta, PkgId,
    RpmDb, RpmDbConn, UrpmError,
};
use urpm_config::AppConfig;
use urpm_hdlist::{read_synthesis, read_synthesis_dir, SynthesisPackage};
use urpm_media::local_dir_for;

/// Failure while assembling the catalog.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(transparent)]
    Db(#[from] UrpmError),
}

/// Available and installed packages visible to commands.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    packages: Vec<PackageMeta>,
    installed: Vec<InstalledPkg>,
    media: Vec<Media>,
    cache_root: PathBuf,
    source_names: HashMap<PkgId, String>,
    warnings: Vec<String>,
}

impl Catalog {
    /// Loads installed packages from `db` and available packages from the
    /// media cache under `var/lib/urpmi`.
    pub fn load(config: &AppConfig, db: &dyn RpmDb) -> Result<Self, CatalogError> {
        let connection = db.open(config.rpmdb_path(), DbMode::ReadOnly)?;
        let mut installed: Vec<InstalledPkg> = Vec::new();
        connection.iter_installed(&mut |package| installed.push(package.clone()))?;

        let cache_root = config
            .root()
            .map(|root| root.join("var/lib/urpmi"))
            .unwrap_or_else(|| PathBuf::from("/var/lib/urpmi"));

        let mut packages = Vec::new();
        let mut source_names = HashMap::new();
        let mut warnings = Vec::new();
        for media in config.media() {
            if !media.enabled {
                continue;
            }

            let dir = local_dir_for(&cache_root, &media.name);
            let nested = dir.join("media_info");
            let old_flat = cache_root.join(format!("synthesis.hdlist.{}.cz", media.name));

            let mut entries = Vec::new();
            let mut last_error = None;
            for candidate in [&dir, &nested] {
                if !candidate.is_dir() {
                    continue;
                }
                match read_synthesis_dir(candidate) {
                    Ok(found) if !found.is_empty() => {
                        entries = found;
                        break;
                    }
                    Ok(_) => {}
                    Err(err) => last_error = Some(err),
                }
            }

            if entries.is_empty() && old_flat.is_file() {
                match read_synthesis(&old_flat) {
                    Ok(found) => entries = found,
                    Err(err) => last_error = Some(err),
                }
            }

            if entries.is_empty() {
                if let Some(err) = last_error {
                    warnings.push(format!("medium '{}': {err}", media.name));
                } else {
                    warnings.push(format!(
                        "medium '{}': no synthesis in {} or {}",
                        media.name,
                        dir.display(),
                        old_flat.display()
                    ));
                }
                continue;
            }

            for entry in &entries {
                let package = package_from_synthesis(entry, &media.name);
                source_names.insert(package.id.clone(), synthesis_source_name(entry));
                packages.push(package);
            }
        }

        // File dependencies cannot be represented in synthesis. Ask the DB
        // which installed package owns each required path.
        let file_dependencies: HashSet<&str> = packages
            .iter()
            .flat_map(|package| &package.requires)
            .map(|dependency| dependency.name.as_str())
            .filter(|name| name.starts_with('/'))
            .collect();
        for file in file_dependencies {
            let Ok(providers) = connection.file_providers(file) else {
                continue;
            };
            for provider in providers {
                if let Some(installed) = installed
                    .iter_mut()
                    .find(|installed| installed.nevra == provider.nevra)
                {
                    if !installed.files.iter().any(|known| known == file) {
                        installed.files.push(file.to_string());
                    }
                }
            }
        }

        if let Ok(file_capabilities) = connection.file_capabilities() {
            for (name, capabilities) in file_capabilities {
                for installed in installed
                    .iter_mut()
                    .filter(|installed| installed.nevra.name == name)
                {
                    for capability in &capabilities {
                        if !installed
                            .provides
                            .iter()
                            .any(|provided| provided.name == *capability)
                        {
                            installed.provides.push(Dep {
                                name: capability.clone(),
                                op: DepOp::Any,
                                evr: None,
                                kind: DepKind::Provides,
                                raw: None,
                            });
                        }
                    }
                }
            }
        }

        Ok(Self {
            packages,
            installed,
            media: config.media().to_vec(),
            cache_root,
            source_names,
            warnings,
        })
    }

    pub fn from_parts(
        packages: Vec<PackageMeta>,
        installed: Vec<InstalledPkg>,
        warnings: Vec<String>,
    ) -> Self {
        Self {
            packages,
            installed,
            media: Vec::new(),
            cache_root: PathBuf::from("/var/lib/urpmi"),
            source_names: HashMap::new(),
            warnings,
        }
    }

    pub fn packages(&self) -> &[PackageMeta] {
        &self.packages
    }

    pub fn installed(&self) -> &[InstalledPkg] {
        &self.installed
    }

    pub fn media(&self) -> &[Media] {
        &self.media
    }

    pub fn media_for(&self, name: &str) -> Option<&Media> {
        self.media.iter().find(|media| media.name == name)
    }

    pub fn cache_root(&self) -> &std::path::Path {
        &self.cache_root
    }

    /// Finds a local RPM for a package in the media cache or in a local medium.
    /// Candidate RPM filename from synthesis metadata.
    pub fn source_name(&self, package: &PackageMeta) -> Option<&str> {
        self.source_names.get(&package.id).map(String::as_str)
    }

    /// Finds a local RPM for a package in the media cache or in a local medium.
    pub fn find_source(&self, package: &PackageMeta) -> Option<PathBuf> {
        let media = self.media_for(&package.media)?;
        let expected = format!(
            "{}-{}-{}",
            package.nevra.name, package.nevra.evr.version, package.nevra.evr.release
        );
        let suffix = format!(".{}.rpm", package.nevra.arch);
        let direct_name = self
            .source_name(package)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{expected}{suffix}"));

        let mut dirs = vec![local_dir_for(&self.cache_root, &media.name)];
        if let Some(local) = local_media_path(&media.url) {
            dirs.push(local);
        }

        for dir in dirs {
            let direct = dir.join(&direct_name);
            if direct.is_file() {
                return Some(direct);
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut candidates: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(|name| name.starts_with(&expected) && name.ends_with(&suffix))
                            .unwrap_or(false)
                })
                .collect();
            candidates.sort();
            if let Some(path) = candidates.into_iter().next() {
                return Some(path);
            }
        }
        None
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn by_name(&self, name: &str) -> Vec<&PackageMeta> {
        self.packages
            .iter()
            .filter(|package| package.nevra.name == name)
            .collect()
    }

    /// Adds a provider relation discovered from the live RPM database.
    /// Re-reads full requires/provides/files for all installed packages.
    ///
    /// RPM5 queryformat returns only the first element of array tags, so this
    /// uses per-package `rpm -q` queries in parallel for complete metadata.
    pub fn refresh_all_details(&mut self, connection: &dyn RpmDbConn) {
        self.refresh_all_details_with_threads(connection, 32);
    }

    /// Same as [`refresh_all_details`], with an explicit worker count.
    pub fn refresh_all_details_with_threads(&mut self, connection: &dyn RpmDbConn, threads: usize) {
        if self.installed.is_empty() {
            return;
        }
        let threads = threads.max(1);
        let chunk_size = self.installed.len().div_ceil(threads);
        std::thread::scope(|scope| {
            for chunk in self.installed.chunks_mut(chunk_size) {
                scope.spawn(move || {
                    for package in chunk {
                        if let Ok((requires, provides, files)) = connection.details_of(package) {
                            package.requires = requires;
                            package.provides = provides;
                            package.files = files;
                        }
                    }
                });
            }
        });
    }

    /// Re-reads full metadata for selected installed packages.
    pub fn refresh_details(&mut self, connection: &dyn RpmDbConn, names: &HashSet<String>) {
        for installed in &mut self.installed {
            if !names.contains(&installed.nevra.name) {
                continue;
            }
            if let Ok((requires, provides, files)) = connection.details_of(installed) {
                installed.requires = requires;
                installed.provides = provides;
                installed.files = files;
            }
        }
    }

    pub fn add_provides(&mut self, capability: &str, providers: &[InstalledPkg]) {
        for provider in providers {
            if let Some(installed) = self
                .installed
                .iter_mut()
                .find(|installed| installed.nevra == provider.nevra)
            {
                if capability.starts_with('/')
                    && !installed.files.iter().any(|file| file == capability)
                {
                    // File dependencies are resolved from basenames; the bulk
                    // RPMDB query does not load file lists.
                    installed.files.push(capability.to_string());
                }
                if !installed
                    .provides
                    .iter()
                    .any(|provided| provided.name == capability)
                {
                    installed.provides.push(Dep {
                        name: capability.to_string(),
                        op: DepOp::Any,
                        evr: None,
                        kind: DepKind::Provides,
                        raw: None,
                    });
                }
            }
        }
    }

    pub fn installed_by_name(&self, name: &str) -> Vec<&InstalledPkg> {
        self.installed
            .iter()
            .filter(|package| package.nevra.name == name)
            .collect()
    }

    pub fn available_by_media(&self) -> HashMap<&str, usize> {
        let mut counts = HashMap::new();
        for package in &self.packages {
            *counts.entry(package.media.as_str()).or_insert(0) += 1;
        }
        counts
    }
}

/// Converts a synthesis entry into the shared package model.
pub fn package_from_synthesis(entry: &SynthesisPackage, media: &str) -> PackageMeta {
    let nevra = Nevra::new(
        entry.name.clone(),
        Evr::new(entry.epoch, entry.version.clone(), entry.release.clone()),
        entry.arch.clone(),
    );

    PackageMeta {
        id: PkgId::from(nevra.clone()),
        nevra,
        media: media.to_string(),
        size: entry.size,
        group: if entry.group.is_empty() {
            None
        } else {
            Some(entry.group.clone())
        },
        disttag: entry.disttag.clone(),
        distepoch: entry.distepoch.clone(),
        summary: entry.summary.clone(),
        description: String::new(),
        requires: parse_deps(&entry.requires, DepKind::Requires),
        provides: parse_deps(&entry.provides, DepKind::Provides),
        conflicts: parse_deps(&entry.conflicts, DepKind::Conflicts),
        obsoletes: parse_deps(&entry.obsoletes, DepKind::Obsoletes),
        files: Vec::new(),
    }
}

/// Builds NVRA (without epoch) including disttag and distepoch.
pub fn fullname(package: &PackageMeta) -> String {
    build_fullname(
        &package.nevra,
        package.disttag.as_deref(),
        package.distepoch.as_deref(),
    )
}

/// Builds NVRA for an installed package.
///
/// rpm5 splits the release suffix across `DISTTAG` and `DISTEPOCH`
/// (`R11` + `0` -> `R110`, `rosa` + `2016.1` -> `rosa2016.1`), and the
/// reference NVRA concatenates them without a separator.
pub fn installed_fullname(package: &InstalledPkg) -> String {
    build_fullname(
        &package.nevra,
        package.disttag.as_deref(),
        package.distepoch.as_deref(),
    )
}

fn build_fullname(nevra: &Nevra, disttag: Option<&str>, distepoch: Option<&str>) -> String {
    let mut name = format!("{}-{}-{}", nevra.name, nevra.evr.version, nevra.evr.release);
    if let Some(tag) = disttag.map(str::trim).filter(|tag| !tag.is_empty()) {
        if tag.starts_with('.') {
            name.push_str(tag);
        } else {
            name.push('-');
            name.push_str(tag);
        }
    }
    if let Some(epoch) = distepoch.map(str::trim).filter(|value| !value.is_empty()) {
        name.push_str(epoch);
    }
    format!("{name}.{}", nevra.arch)
}

/// Builds the conventional RPM filename from a synthesis entry.
///
/// rpm5 splits the release suffix across `DISTTAG` and `DISTEPOCH`
/// (`R11` + `0` -> `R110`), and the file name concatenates them without a
/// separator.
pub fn synthesis_source_name(entry: &SynthesisPackage) -> String {
    let mut name = format!("{}-{}-{}", entry.name, entry.version, entry.release);
    if let Some(tag) = entry
        .disttag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        if tag.starts_with('.') {
            name.push_str(tag);
        } else {
            name.push('-');
            name.push_str(tag);
        }
    }
    if let Some(epoch) = entry
        .distepoch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        name.push_str(epoch);
    }
    format!("{name}.{}.rpm", entry.arch)
}

fn local_media_path(url: &str) -> Option<PathBuf> {
    if let Some(path) = url.strip_prefix("file://") {
        return Some(PathBuf::from(path));
    }
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("ftp://") {
        return None;
    }
    Some(PathBuf::from(url))
}

fn parse_deps(entries: &[String], kind: DepKind) -> Vec<Dep> {
    entries
        .iter()
        .filter_map(|entry| parse_dep(entry, kind))
        .collect()
}

/// Parses the synthesis representation `name[op evr]` or a bare name.
pub fn parse_dep(value: &str, kind: DepKind) -> Option<Dep> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    if let Some(open) = value.rfind('[') {
        if value.ends_with(']') && open + 1 < value.len() {
            let name = value[..open].trim();
            let inner = value[open + 1..value.len() - 1].trim();
            if name.is_empty() {
                return None;
            }
            if inner == "*" || inner.starts_with('?') {
                return Some(Dep {
                    name: name.to_string(),
                    op: DepOp::Any,
                    evr: None,
                    kind,
                    raw: None,
                });
            }
            let (op_text, evr_text) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
            return Some(Dep {
                name: name.to_string(),
                op: parse_op(op_text),
                evr: Evr::parse(evr_text),
                kind,
                raw: Some(format!("{name} {op_text} {evr_text}")),
            });
        }
    }

    Some(Dep {
        name: value.to_string(),
        op: DepOp::Any,
        evr: None,
        kind,
        raw: Some(value.to_string()),
    })
}

fn parse_op(value: &str) -> DepOp {
    match value {
        "=" | "==" => DepOp::Eq,
        "<" => DepOp::Lt,
        "<=" => DepOp::Le,
        ">" => DepOp::Gt,
        ">=" => DepOp::Ge,
        _ => DepOp::Any,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urpm_api::{DbMode, RpmDbConn};

    #[test]
    fn installed_fullname_concatenates_disttag_and_distepoch() {
        let package = InstalledPkg {
            nevra: Nevra::new("openssh", Evr::new(0, "9.6p1", "2"), "x86_64"),
            size: 0,
            install_time: 0,
            vendor: None,
            disttag: Some("R11".to_string()),
            distepoch: Some("0".to_string()),
            requires: Vec::new(),
            provides: Vec::new(),
            files: Vec::new(),
        };
        assert_eq!(installed_fullname(&package), "openssh-9.6p1-2-R110.x86_64");

        let glibc = InstalledPkg {
            nevra: Nevra::new("glibc", Evr::new(0, "2.24", "11"), "x86_64"),
            disttag: Some("rosa".to_string()),
            distepoch: Some("2016.1".to_string()),
            ..package
        };
        assert_eq!(
            installed_fullname(&glibc),
            "glibc-2.24-11-rosa2016.1.x86_64"
        );
    }

    #[test]
    fn parses_bare_and_versioned_dependencies() {
        assert_eq!(parse_dep("bash", DepKind::Requires).unwrap().op, DepOp::Any);

        let equal = parse_dep("zstd[== 1.5.6-1]", DepKind::Provides).unwrap();
        assert_eq!(equal.name, "zstd");
        assert_eq!(equal.op, DepOp::Eq);
        assert_eq!(equal.evr.unwrap().version, "1.5.6");

        let epoch = parse_dep("foo[>= 1:2.0-1]", DepKind::Requires).unwrap();
        assert_eq!(epoch.op, DepOp::Ge);
        let evr = epoch.evr.unwrap();
        assert_eq!(evr.epoch, 1);
        assert_eq!(evr.version, "2.0");
        assert_eq!(evr.release, "1");

        let distepoch = parse_dep("bar[<= 1.5.6-1:11]", DepKind::Requires).unwrap();
        let evr = distepoch.evr.unwrap();
        assert_eq!(evr.epoch, 0);
        assert_eq!(evr.version, "1.5.6");
        assert_eq!(evr.release, "1");

        assert!(parse_dep("script[*]", DepKind::Requires)
            .unwrap()
            .evr
            .is_none());
        assert!(parse_dep("", DepKind::Requires).is_none());
    }

    #[test]
    fn builds_source_filename_from_disttag() {
        let mut entry = SynthesisPackage {
            name: "zstd".to_string(),
            version: "1.5.6".to_string(),
            release: "1".to_string(),
            arch: "x86_64".to_string(),
            disttag: Some("R11".to_string()),
            ..SynthesisPackage::default()
        };
        assert_eq!(synthesis_source_name(&entry), "zstd-1.5.6-1-R11.x86_64.rpm");

        entry.distepoch = Some("0".to_string());
        assert_eq!(
            synthesis_source_name(&entry),
            "zstd-1.5.6-1-R110.x86_64.rpm"
        );

        entry.disttag = Some(".rosa2016.1".to_string());
        assert_eq!(
            synthesis_source_name(&entry),
            "zstd-1.5.6-1.rosa2016.10.x86_64.rpm"
        );

        entry.disttag = None;
        entry.distepoch = None;
        assert_eq!(synthesis_source_name(&entry), "zstd-1.5.6-1.x86_64.rpm");
    }

    #[test]
    fn converts_synthesis_entry() {
        let entry = SynthesisPackage {
            name: "zstd".to_string(),
            version: "1.5.6".to_string(),
            release: "1".to_string(),
            arch: "x86_64".to_string(),
            epoch: 2,
            size: 1234,
            group: "Archiving/Compression".to_string(),
            summary: "Fast compression".to_string(),
            provides: vec!["zstd[== 1.5.6-1]".to_string()],
            requires: vec!["libc[>= 2.0]".to_string()],
            ..SynthesisPackage::default()
        };

        let package = package_from_synthesis(&entry, "Core");
        assert_eq!(package.nevra.evr.epoch, 2);
        assert_eq!(package.nevra.name, "zstd");
        assert_eq!(package.media, "Core");
        assert_eq!(package.group.as_deref(), Some("Archiving/Compression"));
        assert_eq!(package.requires.len(), 1);
        assert_eq!(package.provides.len(), 1);
    }

    struct MockDb {
        installed: Vec<InstalledPkg>,
    }

    struct MockConn {
        installed: Vec<InstalledPkg>,
    }

    impl RpmDb for MockDb {
        fn open(
            &self,
            _path: &std::path::Path,
            _mode: DbMode,
        ) -> urpm_api::Result<Box<dyn RpmDbConn>> {
            Ok(Box::new(MockConn {
                installed: self.installed.clone(),
            }))
        }
    }

    impl RpmDbConn for MockConn {
        fn what_provides(&self, _capability: &str) -> urpm_api::Result<Vec<InstalledPkg>> {
            Ok(Vec::new())
        }

        fn find_by_name(&self, name: &str) -> urpm_api::Result<Vec<InstalledPkg>> {
            Ok(self
                .installed
                .iter()
                .filter(|package| package.nevra.name == name)
                .cloned()
                .collect())
        }

        fn find_by_nevra(&self, nevra: &str) -> urpm_api::Result<Option<InstalledPkg>> {
            Ok(self
                .installed
                .iter()
                .find(|package| package.nevra.to_string() == nevra)
                .cloned())
        }

        fn iter_installed(&self, cb: &mut dyn FnMut(&InstalledPkg)) -> urpm_api::Result<()> {
            for package in &self.installed {
                cb(package);
            }
            Ok(())
        }

        fn file_providers(&self, _path: &str) -> urpm_api::Result<Vec<InstalledPkg>> {
            Ok(Vec::new())
        }

        fn is_writable(&self) -> bool {
            false
        }
    }

    #[test]
    fn loads_catalog_from_media_and_db() {
        use std::fs;
        use std::path::Path;
        use std::sync::atomic::{AtomicU64, Ordering};

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("urpm-catalog-{}-{unique}", std::process::id()));
        let config_dir = root.join("etc/urpmi");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("urpmi.cfg"),
            "{\n}\nCore http://example/ {\n}\n",
        )
        .unwrap();
        let media_dir = root.join("var/lib/urpmi/Core");
        fs::create_dir_all(&media_dir).unwrap();
        fs::write(
            media_dir.join("synthesis.hdlist"),
            "@requires@libc\n@info@nano-7.2-1.x86_64@0@456@Editors\n",
        )
        .unwrap();
        fs::write(media_dir.join("nano-7.2-1.x86_64.rpm"), b"").unwrap();

        let config = AppConfig::load(urpm_config::LoadOptions {
            root: Some(root.clone()),
            substitutions: Some(urpm_config::Substitutions::new("x86_64", "2016.1", "host")),
            read_config_d: false,
            ..urpm_config::LoadOptions::default()
        })
        .unwrap();

        let db = MockDb {
            installed: vec![InstalledPkg {
                nevra: Nevra::new("bash", Evr::new(0, "5.1", "1"), "x86_64"),
                size: 100,
                install_time: 0,
                vendor: None,
                disttag: None,
                distepoch: None,
                requires: Vec::new(),
                provides: Vec::new(),
                files: Vec::new(),
            }],
        };

        let catalog = Catalog::load(&config, &db).unwrap();
        assert_eq!(catalog.installed().len(), 1);
        assert_eq!(catalog.packages().len(), 1);
        assert_eq!(catalog.packages()[0].nevra.name, "nano");
        assert_eq!(catalog.packages()[0].requires[0].name, "libc");
        assert!(catalog.find_source(&catalog.packages()[0]).is_some());

        let _ = fs::remove_dir_all(Path::new(&root));
    }
}
