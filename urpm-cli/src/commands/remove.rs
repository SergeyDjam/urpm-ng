use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{bail, Result};
use urpm_api::{ConfigView, DbMode, InstallOptions, PkgId, ProgressSink, RpmDb};
use urpm_catalog::Catalog;
use urpm_config::{AppConfig, LoadOptions};
use urpm_db_rpmcli::RpmCliDb;
use urpm_resolve::{remove, RemoveOptions};

use super::install_native::{confirm, make_installer, render_plan};

#[allow(clippy::too_many_arguments)]
pub fn run(
    packages: &[String],
    test: bool,
    force: bool,
    auto: bool,
    root: Option<&str>,
    justdb: bool,
    noscripts: bool,
    config_path: Option<&str>,
    tx_backend: &str,
) -> Result<()> {
    if packages.is_empty() {
        bail!("no packages specified");
    }

    let config = AppConfig::load(LoadOptions {
        config_path: config_path.map(PathBuf::from),
        root: root.map(PathBuf::from),
        ..LoadOptions::default()
    })?;

    let mut db = RpmCliDb::new();
    if let Some(root) = config.root() {
        db = db.with_root(root);
    }
    let debug = std::env::var_os("URPM_DEBUG_CASCADE").is_some();
    let connection = db.open(config.rpmdb_path(), DbMode::ReadOnly)?;
    let mut installed = Vec::new();
    connection.iter_installed(&mut |package| installed.push(package.clone()))?;

    // rpm5's bulk --qf returns only the first array element, so full
    // requires/provides are loaded per package before building the reverse
    // dependency closure.
    if debug {
        eprintln!(
            "remove: loading full metadata for {} installed package(s)",
            installed.len()
        );
    }
    let mut catalog = Catalog::from_parts(Vec::new(), installed, Vec::new());
    // Fewer workers than the read-only catalog path: the target RPMDB may be
    // a freshly recovered BDB environment where heavy concurrent opens hurt.
    catalog.refresh_all_details_with_threads(&*connection, 8);
    let mut installed = catalog.installed().to_vec();
    if debug {
        eprintln!("remove: metadata loaded, loading file lists");
    }

    // File dependencies (`/usr/bin/less`) need the owned-file lists. The bulk
    // query does not provide them, so load them per package in parallel.
    let rpmdb_path = config.rpmdb_path();
    let threads = 8usize;
    let chunk_size = installed.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for chunk in installed.chunks_mut(chunk_size) {
            let db = db.clone();
            scope.spawn(move || {
                for package in chunk {
                    if let Ok(files) = db.list_files(rpmdb_path, package) {
                        package.files = files;
                    }
                }
            });
        }
    });
    if debug {
        eprintln!("remove: file lists loaded, planning cascade");
    }

    // Some installed requirements are scriptlet-only. rpm's text query loses
    // the sense flags, so discover them from XML for the packages that end up
    // in the removal closure and re-plan until the closure is stable.
    let mut scriptlet: HashMap<PkgId, HashSet<String>> = HashMap::new();
    let mut loaded: HashSet<PkgId> = HashSet::new();
    let plan = loop {
        let options = RemoveOptions {
            allow_nodeps: force,
            force,
            cascade: auto,
            scriptlet: scriptlet.clone(),
        };
        let plan = remove(&installed, packages, &options)
            .map_err(|err| anyhow::anyhow!(err.to_string()))?;

        let mut discovered = false;
        for step in &plan.steps {
            let id = &step.package.id;
            if !loaded.insert(id.clone()) {
                continue;
            }
            let Some(installed_pkg) = installed.iter().find(|pkg| &pkg.id() == id) else {
                continue;
            };
            match db.scriptlet_requires(rpmdb_path, installed_pkg) {
                Ok(names) if !names.is_empty() => {
                    if debug {
                        let mut names: Vec<&String> = names.iter().collect();
                        names.sort();
                        eprintln!(
                            "remove: {} scriptlet requires: {}",
                            installed_pkg.nevra,
                            names
                                .iter()
                                .map(|name| name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    scriptlet.insert(id.clone(), names);
                    discovered = true;
                }
                Ok(_) => {}
                Err(err) => {
                    if debug {
                        eprintln!(
                            "remove: cannot read scriptlet flags for {}: {err}",
                            installed_pkg.nevra
                        );
                    }
                }
            }
        }

        if !discovered {
            break plan;
        }
    };

    print!("{}", render_plan(&plan, &installed));
    if test {
        return Ok(());
    }
    if !auto && !confirm()? {
        println!("Removal cancelled.");
        return Ok(());
    }

    let install_options = InstallOptions {
        // The reverse-dependency closure is already computed; --nodeps keeps
        // rpm from reordering/failing individual erases in the cascade.
        allow_nodeps: force || auto,
        just_db: justdb,
        no_scripts: noscripts,
        ..InstallOptions::default()
    };
    let installer = make_installer(tx_backend, &config);
    if debug {
        eprintln!("remove: executing {} erase step(s)", plan.steps.len());
    }
    let prepared = installer.plan(&plan, &install_options)?;
    let mut progress = SilentProgress { debug };
    let report = installer.execute(&prepared, &mut progress)?;
    println!("Removed: {}", report.removed.len());
    Ok(())
}

struct SilentProgress {
    debug: bool,
}

impl ProgressSink for SilentProgress {
    fn start(&mut self, label: &str, _total: Option<u64>) {
        if self.debug {
            eprintln!("remove: erasing {label}");
        }
    }
    fn advance(&mut self, _bytes: u64) {}
    fn finish(&mut self) {}
}
