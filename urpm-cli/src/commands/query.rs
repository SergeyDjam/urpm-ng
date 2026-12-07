use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use urpm_api::{
    AutoSelectRequest, ConfigView, DbMode, Dep, InstalledPkg, PackageMeta, ResolveOptions, RpmDb,
};
use urpm_catalog::Catalog;
use urpm_config::{AppConfig, LoadOptions};
use urpm_db_rpmcli::RpmCliDb;
use urpm_resolve::auto_select as auto_select_plan;

// Transitional CLI surface mirrors the reference flags positionally (see ARC-1).
#[allow(clippy::too_many_arguments)]
pub fn run(
    name: Option<String>,
    rpmdb_backend: &str,
    list: bool,
    requires: bool,
    provides: bool,
    fuzzy: bool,
    full: bool,
    files: bool,
    _synthesis_dir: &str,
    all: bool,
    _debug: bool,
    update: bool,
    media: Option<String>,
    excludemedia: Option<String>,
    searchmedia: Option<String>,
    sortmedia: Option<String>,
    ignorearch: bool,
    summary: bool,
    conflicts: bool,
    obsoletes: bool,
    suggests: bool,
    whatprovides: bool,
    whatrequires: bool,
    whatrequires_recursive: bool,
    src: bool,
    changelog: bool,
    sourcerpm: bool,
    auto_orphans: bool,
    auto_select: bool,
    not_available: bool,
    list_media: bool,
    list_url: bool,
    dump_config: bool,
    env: Option<String>,
    root: Option<String>,
    urpmi_root: Option<String>,
    _quiet: bool,
    _verbose: bool,
    config_path: Option<&str>,
) -> Result<()> {
    if list_media || list_url || dump_config {
        crate::commands::media::show_config(config_path, list_media, list_url, dump_config)?;
        return Ok(());
    }

    if src {
        bail!("--src is not implemented by the native backend");
    }
    if changelog {
        bail!("--changelog is not implemented by the native backend");
    }
    if sourcerpm {
        bail!("--sourcerpm is not implemented by the native backend");
    }
    if env.is_some() {
        bail!("--env is not implemented by the native backend");
    }
    if searchmedia.is_some() {
        bail!("--searchmedia is not implemented by the native backend");
    }
    if sortmedia.is_some() {
        bail!("--sortmedia is not implemented by the native backend");
    }
    if list && name.is_some() {
        bail!("use -l to list files");
    }

    let handled = query_catalog(
        config_path,
        root.as_deref().or(urpmi_root.as_deref()),
        rpmdb_backend,
        name.as_deref(),
        list,
        all,
        full,
        files,
        fuzzy,
        media.as_deref(),
        update,
        excludemedia.as_deref(),
        summary,
        requires,
        provides,
        conflicts,
        obsoletes,
        suggests,
        whatprovides,
        whatrequires,
        not_available,
        auto_select,
        ignorearch,
        whatrequires_recursive,
        auto_orphans,
    )?;
    if !handled {
        // Reference urpmq exits 1 without a message when nothing matched.
        std::process::exit(1);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn query_catalog(
    config_path: Option<&str>,
    root: Option<&str>,
    rpmdb_backend: &str,
    name: Option<&str>,
    list: bool,
    all: bool,
    full: bool,
    files: bool,
    fuzzy: bool,
    media: Option<&str>,
    update: bool,
    excludemedia: Option<&str>,
    summary: bool,
    requires: bool,
    provides: bool,
    conflicts: bool,
    obsoletes: bool,
    suggests: bool,
    whatprovides: bool,
    whatrequires: bool,
    not_available: bool,
    auto_select: bool,
    ignorearch: bool,
    whatrequires_recursive: bool,
    auto_orphans: bool,
) -> Result<bool> {
    let config = AppConfig::load(LoadOptions {
        config_path: config_path.map(PathBuf::from),
        root: root.map(PathBuf::from),
        ..LoadOptions::default()
    })?;

    let db: Box<dyn RpmDb> = match rpmdb_backend {
        "bdb" => Box::new(urpm_db_bdb::BdbDb::new()),
        _ => {
            let mut rpmcli = RpmCliDb::new();
            if let Some(root) = config.root() {
                rpmcli = rpmcli.with_root(root);
            }
            Box::new(rpmcli)
        }
    };
    let connection = db.open(config.rpmdb_path(), DbMode::ReadOnly)?;
    let catalog = Catalog::load(&config, &*db)?;
    if catalog.packages().is_empty() {
        for warning in catalog.warnings() {
            eprintln!("warning: {warning}");
        }
        if summary || requires || provides || conflicts || obsoletes || suggests {
            bail!("no package metadata in the cache; run `urpm-ng media update`");
        }
        if !list && !all && !auto_orphans && !not_available && !auto_select {
            return Ok(false);
        }
    }

    let excluded: HashSet<&str> = excludemedia
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let update_media: HashSet<&str> = catalog
        .media()
        .iter()
        .filter(|entry| entry.update)
        .map(|entry| entry.name.as_str())
        .collect();
    let packages: Vec<&PackageMeta> = catalog
        .packages()
        .iter()
        .filter(|package| media.is_none_or(|media| package.media == media))
        .filter(|package| !excluded.contains(package.media.as_str()))
        .filter(|package| !update || update_media.contains(package.media.as_str()))
        .collect();

    if auto_orphans {
        let unrequested =
            read_unrequested(&config.rpmdb_path().join("installed-through-deps.list"))?;
        for orphan in compute_orphans(catalog.installed(), &unrequested) {
            println!("{orphan}");
        }
        return Ok(true);
    }

    if whatrequires_recursive {
        use std::collections::{BTreeMap, HashSet};

        let requested = name.unwrap_or_default();
        if requested.is_empty() {
            bail!("package or capability is required");
        }
        let mut frontier = vec![requested.to_string()];
        let mut seen_capabilities = HashSet::new();
        let mut found = BTreeMap::new();

        while let Some(capability) = frontier.pop() {
            if !seen_capabilities.insert(capability.clone()) {
                continue;
            }
            for package in packages.iter().copied() {
                if !package
                    .requires
                    .iter()
                    .any(|dependency| dependency.name == capability)
                {
                    continue;
                }
                if found.insert(package.id.clone(), package).is_none() {
                    frontier.push(package.nevra.name.clone());
                    for provided in &package.provides {
                        frontier.push(provided.name.clone());
                    }
                }
            }
        }

        for package in found.values() {
            println!("{}", nvra(package));
        }
        return Ok(true);
    }

    if auto_select {
        let options = ResolveOptions {
            skip: config.skip_patterns().to_vec(),
            prefer: config.prefer_patterns().to_vec(),
            strict_arch: false,
            keep_unused: false,
            allow_nodeps: false,
            downgrade: false,
            auto_update: true,
            media_filter: media.map(str::to_string),
        };
        let candidates: Vec<PackageMeta> =
            packages.iter().map(|package| (*package).clone()).collect();
        let plan = auto_select_plan(&AutoSelectRequest {
            installed: catalog.installed(),
            candidates: &candidates,
            options,
        })
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
        let _ = ignorearch;
        for step in &plan.steps {
            if summary {
                let package = &step.package;
                println!(
                    "{} : {} ( {}{}-{} )",
                    package.nevra.name,
                    package.summary,
                    if package.nevra.evr.epoch != 0 {
                        format!("{}:", package.nevra.evr.epoch)
                    } else {
                        String::new()
                    },
                    package.nevra.evr.version,
                    package.nevra.evr.release
                );
            } else if full {
                println!("{}", urpm_catalog::fullname(&step.package));
            } else {
                println!("{}", step.package.nevra.name);
            }
        }
        return Ok(true);
    }

    if not_available {
        use std::collections::HashSet;

        let available: HashSet<String> = packages
            .iter()
            .map(|package| urpm_catalog::fullname(package))
            .collect();
        for installed in catalog.installed() {
            let fullname = urpm_catalog::installed_fullname(installed);
            // Reference: `$available{$s} || !$p->arch || print`.
            // Packages without arch (gpg-pubkey) are never reported.
            if !installed.nevra.arch.is_empty() && !available.contains(&fullname) {
                println!("{fullname}");
            }
        }
        return Ok(true);
    }

    if list {
        // Reference urpmq --list concatenates the per-media names files, so
        // the same package name may appear once per media.
        let mut names: Vec<&str> = packages
            .iter()
            .map(|package| package.nevra.name.as_str())
            .collect();
        names.sort_unstable();
        for name in names {
            println!("{name}");
        }
        return Ok(true);
    }

    let capability = name.unwrap_or_default();
    if (whatprovides || whatrequires) && capability.is_empty() {
        bail!("package or capability is required");
    }

    let mut selected: Vec<&PackageMeta> = packages
        .iter()
        .copied()
        .filter(|package| {
            if whatprovides {
                package.provides.iter().any(|dep| dep.name == capability)
                    || package.nevra.name == capability
                    || package.files.iter().any(|file| file == capability)
            } else if whatrequires {
                package.requires.iter().any(|dep| dep.name == capability)
            } else if name.is_none() {
                true
            } else if fuzzy {
                package.nevra.name.contains(capability)
            } else {
                package.nevra.name == capability || package.nevra.to_string() == capability
            }
        })
        .collect();
    // Reference urpmq sorts by package name and then by depslist index
    // (media order). A stable sort by name keeps the catalog order within a
    // name, which also determines the order of `a|b` choices for `-f`.
    selected.sort_by(|left, right| left.nevra.name.cmp(&right.nevra.name));
    if selected.is_empty() && !list && !all && !whatprovides && !whatrequires {
        if summary || requires || provides || conflicts || obsoletes || suggests {
            bail!("package '{capability}' was not found in the cached media");
        }
        return Ok(false);
    }

    if files {
        for package in &selected {
            if let Some(installed) = catalog.installed().iter().find(|installed| {
                installed.nevra.name == package.nevra.name
                    && installed.nevra.arch == package.nevra.arch
            }) {
                for file in connection.files_of(installed)? {
                    println!("{file}");
                }
            } else if let Some(source) = catalog.find_source(package) {
                let info = urpm_rpm_header::read_file(&source)?;
                for file in info.files {
                    println!("{file}");
                }
            }
        }
        return Ok(true);
    }

    if summary {
        for package in selected {
            println!(
                "{} : {} ( {}{}-{} )",
                package.nevra.name,
                package.summary,
                if package.nevra.evr.epoch != 0 {
                    format!("{}:", package.nevra.evr.epoch)
                } else {
                    String::new()
                },
                package.nevra.evr.version,
                package.nevra.evr.release
            );
        }
        return Ok(true);
    }

    if requires || provides || conflicts || obsoletes || suggests {
        let dependencies = |package: &PackageMeta| -> Vec<String> {
            if provides {
                package.provides.iter().map(ToString::to_string).collect()
            } else if requires {
                package.requires.iter().map(ToString::to_string).collect()
            } else if conflicts {
                package.conflicts.iter().map(ToString::to_string).collect()
            } else if obsoletes {
                package.obsoletes.iter().map(ToString::to_string).collect()
            } else {
                Vec::new()
            }
        };
        let multiple = selected.len() > 1;
        for package in selected {
            for dependency in dependencies(package) {
                if multiple {
                    println!("{}: {}", package.nevra.name, dependency);
                } else {
                    println!("{dependency}");
                }
            }
        }
        return Ok(true);
    }

    if name.is_some() && !all && !fuzzy && !whatprovides && !whatrequires {
        // Reference urpmq prints all choices for the requested name on one
        // line, joined by '|' (`urpmq glibc` -> `glibc|glibc`).
        let choices: Vec<String> = selected
            .iter()
            .map(|package| {
                if full {
                    nvra(package)
                } else {
                    package.nevra.name.clone()
                }
            })
            .collect();
        println!("{}", choices.join("|"));
        return Ok(true);
    }

    for package in selected {
        if full || whatprovides || whatrequires {
            println!("{}", nvra(package));
        } else {
            println!("{}", package.nevra.name);
        }
    }
    Ok(true)
}

fn nvra(package: &PackageMeta) -> String {
    urpm_catalog::fullname(package)
}

fn read_unrequested(path: &Path) -> Result<HashSet<String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(err) => return Err(err.into()),
    };
    Ok(text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect())
}

fn compute_orphans(installed: &[InstalledPkg], unrequested: &HashSet<String>) -> Vec<String> {
    let mut candidates: BTreeMap<String, &InstalledPkg> = installed
        .iter()
        .filter(|package| unrequested.contains(&package.nevra.name))
        .map(|package| (package.nevra.name.clone(), package))
        .collect();
    let mut queue: Vec<&InstalledPkg> = installed
        .iter()
        .filter(|package| !unrequested.contains(&package.nevra.name))
        .collect();
    let mut visited = HashSet::new();

    while let Some(package) = queue.pop() {
        if !visited.insert(package.id()) {
            continue;
        }
        let required: Vec<String> = candidates
            .iter()
            .filter(|(_, candidate)| {
                package
                    .requires
                    .iter()
                    .any(|dependency| installed_satisfies(candidate, dependency))
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in required {
            if let Some(candidate) = candidates.remove(&name) {
                queue.push(candidate);
            }
        }
    }

    let mut orphans: Vec<String> = candidates
        .values()
        .map(|package| urpm_catalog::installed_fullname(package))
        .collect();
    orphans.sort();
    orphans.dedup();
    orphans
}

fn installed_satisfies(package: &InstalledPkg, dependency: &Dep) -> bool {
    if dependency.name.starts_with("rpmlib(") || dependency.name.starts_with("config(") {
        return true;
    }
    dependency.name == package.nevra.name
        || package
            .provides
            .iter()
            .any(|provided| provided.name == dependency.name)
        || package.files.iter().any(|file| file == &dependency.name)
}

#[cfg(test)]
mod query_tests {
    use super::*;
    use urpm_api::{Dep, Evr, Nevra, PkgId};

    fn package(name: &str, version: &str, summary: &str) -> PackageMeta {
        let nevra = Nevra::new(name, Evr::new(0, version, "1"), "x86_64");
        PackageMeta {
            id: PkgId::from(nevra.clone()),
            nevra,
            media: "Core".to_string(),
            size: 0,
            group: None,
            disttag: None,
            distepoch: None,
            summary: summary.to_string(),
            description: String::new(),
            requires: vec![Dep::requires("libc")],
            provides: vec![Dep::provides(name)],
            conflicts: Vec::new(),
            obsoletes: Vec::new(),
            files: Vec::new(),
        }
    }

    fn installed(name: &str, requires: &[&str], provides: &[&str]) -> InstalledPkg {
        InstalledPkg {
            nevra: Nevra::new(name, Evr::new(0, "1.0", "1"), "x86_64"),
            size: 0,
            install_time: 0,
            vendor: None,
            disttag: None,
            distepoch: None,
            requires: requires.iter().map(|name| Dep::requires(*name)).collect(),
            provides: provides.iter().map(|name| Dep::provides(*name)).collect(),
            files: Vec::new(),
        }
    }

    #[test]
    fn computes_orphans_through_requires() {
        let packages = vec![
            installed("app", &["lib"], &["app"]),
            installed("lib", &["base"], &["lib"]),
            installed("base", &[], &["base"]),
            installed("orphan", &[], &["orphan"]),
        ];
        let unrequested: HashSet<String> = ["lib", "base", "orphan"]
            .into_iter()
            .map(str::to_string)
            .collect();

        let orphans = compute_orphans(&packages, &unrequested);
        assert_eq!(orphans, ["orphan-1.0-1.x86_64"]);
    }

    #[test]
    fn all_unrequested_are_orphans_without_roots() {
        let packages = vec![installed("lib", &[], &["lib"])];
        let unrequested: HashSet<String> = ["lib".to_string()].into_iter().collect();
        assert_eq!(
            compute_orphans(&packages, &unrequested),
            ["lib-1.0-1.x86_64"]
        );
    }

    #[test]
    fn nvra_omits_epoch() {
        assert_eq!(nvra(&package("nano", "7.2", "")), "nano-7.2-1.x86_64");
    }
}
