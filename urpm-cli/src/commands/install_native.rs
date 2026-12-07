use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use urpm_api::{
    AutoSelectRequest, ConfigView, DbMode, Evr, InstallOptions, InstalledPkg, Installer,
    ProgressSink, ResolveOptions, ResolveRequest, RpmDb, SignatureVerifier, TxAction, TxPlan,
    TxStep,
};
use urpm_catalog::Catalog;
use urpm_config::{AppConfig, LoadOptions};
use urpm_db_rpmcli::RpmCliDb;
use urpm_download::DownloadPolicy;
use urpm_lock_flock::RpmLock;
use urpm_media::{fetch_package_into, update_all};
use urpm_resolve::{auto_select, resolve, ResolutionError};
use urpm_sig_rpmcli::RpmCliVerifier;
use urpm_tx_librpm::TxLibrpm;
use urpm_tx_rpmcli::RpmCliInstaller;

use super::media::RoutingDownloader;

pub struct NativeOptions<'a> {
    pub config_path: Option<&'a str>,
    pub packages: &'a [String],
    pub auto: bool,
    pub auto_update: bool,
    pub media: Option<&'a str>,
    pub skip: Option<&'a str>,
    pub prefer: Option<&'a str>,
    pub allow_nodeps: bool,
    pub strict_arch: bool,
    pub downgrade: bool,
    pub keep: bool,
    pub root: Option<&'a str>,
    pub test: bool,
    pub replace_pkgs: bool,
    pub replace_files: bool,
    pub old_package: bool,
    pub exclude_docs: bool,
    pub no_scripts: bool,
    pub just_db: bool,
    pub no_clean: bool,
    pub no_verify_rpm: bool,
    pub nolock: bool,
    pub wait_lock: bool,
    pub tx_backend: &'a str,
}

pub fn run(options: NativeOptions<'_>) -> Result<()> {
    if !options.auto_update && options.packages.is_empty() {
        bail!("no packages specified and --auto-update is not set");
    }

    let load_options = LoadOptions {
        config_path: options.config_path.map(PathBuf::from),
        root: options.root.map(PathBuf::from),
        ..LoadOptions::default()
    };
    let config = AppConfig::load(load_options)?;

    if options.auto_update {
        let local_root = config
            .root()
            .map(|root| root.join("var/lib/urpmi"))
            .unwrap_or_else(|| PathBuf::from("/var/lib/urpmi"));
        let downloader = super::media::RoutingDownloader::new();
        let policy = DownloadPolicy {
            retry_delay: std::time::Duration::from_millis(200),
            ..DownloadPolicy::default()
        };
        let mut progress = SilentProgress;
        let reports = update_all(
            config.media(),
            &local_root,
            &downloader,
            &policy,
            &mut progress,
        );
        for report in &reports {
            if !report.errors.is_empty() {
                println!("medium \"{}\" is up-to-date", report.media);
                continue;
            } else if report.skipped {
                continue;
            } else if report.updated.is_empty() {
                println!("medium \"{}\" is up-to-date", report.media);
            } else {
                println!("updated medium \"{}\"", report.media);
            }
        }
    }

    if options.nolock && options.wait_lock {
        eprintln!("warning: --wait-lock cannot be used with --nolock");
    }
    let _rpm_lock = if options.nolock {
        None
    } else {
        // urpmi silently continues when the lock file cannot be opened at
        // all (for example a non-root test against a read-only RPMDB).
        match RpmLock::acquire(config.root(), options.wait_lock) {
            Ok(lock) => Some(lock),
            Err(err) => {
                if matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                ) {
                    None
                } else {
                    return Err(err.into());
                }
            }
        }
    };

    let mut db = RpmCliDb::new();
    if let Some(root) = config.root() {
        db = db.with_root(root);
    }
    let mut catalog = Catalog::load(&config, &db)?;

    let mut resolve_options = ResolveOptions {
        skip: config.skip_patterns().to_vec(),
        prefer: config.prefer_patterns().to_vec(),
        strict_arch: options.strict_arch,
        keep_unused: options.keep,
        allow_nodeps: options.allow_nodeps,
        downgrade: options.downgrade,
        auto_update: options.auto_update,
        media_filter: options.media.map(str::to_string),
    };
    append_patterns(&mut resolve_options.skip, options.skip);
    append_patterns(&mut resolve_options.prefer, options.prefer);

    let connection = db.open(config.rpmdb_path(), DbMode::ReadOnly)?;
    catalog.refresh_all_details(&*connection);
    let mut attempts = 0;
    let plan = loop {
        let result = if options.auto_update {
            auto_select(&AutoSelectRequest {
                installed: catalog.installed(),
                candidates: catalog.packages(),
                options: resolve_options.clone(),
            })
        } else {
            resolve(&ResolveRequest {
                installed: catalog.installed(),
                candidates: catalog.packages(),
                names: options.packages,
                options: resolve_options.clone(),
            })
        };

        match result {
            Ok(plan) => break plan,
            Err(err) => {
                if attempts >= 16 {
                    return Err(anyhow::anyhow!(err.to_string()));
                }
                let (capability, chain) = match &err {
                    ResolutionError::Unsatisfied { dep, chain, .. } => (dep.clone(), chain.clone()),
                    _ => return Err(anyhow::anyhow!(err.to_string())),
                };

                let names: HashSet<String> = chain
                    .split(" -> ")
                    .filter_map(|token| {
                        catalog
                            .installed()
                            .iter()
                            .find(|package| token.starts_with(&format!("{}-", package.nevra.name)))
                            .map(|package| package.nevra.name.clone())
                    })
                    .collect();
                if !names.is_empty() {
                    catalog.refresh_details(&*connection, &names);
                    attempts += 1;
                    continue;
                }

                let mut providers = if capability.contains('/') {
                    connection.file_providers(&capability)?
                } else {
                    connection.what_provides(&capability)?
                };
                if providers.is_empty() && !capability.contains('/') {
                    for directory in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
                        let path = format!("{directory}/{capability}");
                        providers = connection.file_providers(&path)?;
                        if !providers.is_empty() {
                            break;
                        }
                    }
                }
                if providers.is_empty() {
                    return Err(anyhow::anyhow!(err.to_string()));
                }
                catalog.add_provides(&capability, &providers);
                attempts += 1;
            }
        }
    };

    if options.auto_update && plan.steps.is_empty() {
        // Reference urpmi prints this instead of the "nothing to do" text
        // when auto-select found no upgrades.
        println!("Packages are up to date");
        return Ok(());
    }

    if options.test {
        if plan
            .steps
            .iter()
            .any(|step| matches!(&step.action, TxAction::Erase))
        {
            // Reference urpmi asks before removing packages and aborts with
            // exit code 17 when the answer is negative (or stdin is closed).
            let mut out = String::new();
            push_already_installed(&mut out, &plan, catalog.installed());
            push_erasure_block(&mut out, &plan);
            print!("{out}");
            print!("(test only, removal will not be actually done) (y/N) ");
            io::stdout().flush()?;
            let mut answer = String::new();
            let _ = io::stdin().read_line(&mut answer)?;
            if !is_yes(&answer) {
                std::process::exit(17);
            }
            return Ok(());
        }
        if plan.steps.is_empty() {
            print!("{}", render_plan(&plan, catalog.installed()));
            return Ok(());
        }

        let mut plan = plan;
        let cache_dir = package_cache_dir(&config);
        prepare_sources(&mut plan, &catalog, &cache_dir)?;
        verify_sources(&plan, &config, &catalog, options.no_verify_rpm)?;
        print_test_header(&plan, catalog.installed(), &cache_dir);

        let install_options = make_install_options(&options, true);
        let installer = make_installer(options.tx_backend, &config);
        let _prepared = installer.plan(&plan, &install_options)?;
        println!("Installation is possible");
        return Ok(());
    }
    if !options.auto && !confirm()? {
        println!("Installation cancelled.");
        return Ok(());
    }

    let mut plan = plan;
    prepare_sources(&mut plan, &catalog, &package_cache_dir(&config))?;
    verify_sources(&plan, &config, &catalog, options.no_verify_rpm)?;

    let install_options = make_install_options(&options, false);
    let installer = make_installer(options.tx_backend, &config);
    let prepared = installer.plan(&plan, &install_options)?;
    let mut progress = SilentProgress;
    let report = installer.execute(&prepared, &mut progress)?;
    println!(
        "Installed: {}, removed: {}",
        report.installed.len(),
        report.removed.len()
    );
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

pub(crate) fn make_installer(backend: &str, config: &AppConfig) -> Box<dyn Installer> {
    let use_librpm = backend == "librpm" || (backend == "auto" && urpm_tx_librpm::is_available());
    if use_librpm {
        let mut installer = TxLibrpm::new();
        if let Some(root) = config.root() {
            installer = installer.with_root(root);
        }
        Box::new(installer)
    } else {
        let mut installer = RpmCliInstaller::new();
        if let Some(root) = config.root() {
            installer = installer.with_root(root);
        }
        Box::new(installer)
    }
}

fn package_cache_dir(config: &AppConfig) -> PathBuf {
    config
        .root()
        .map(|root| root.join("var/cache/urpmi/rpms"))
        .unwrap_or_else(|| PathBuf::from("/var/cache/urpmi/rpms"))
}

fn prepare_sources(plan: &mut TxPlan, catalog: &Catalog, cache_dir: &Path) -> Result<()> {
    for step in &mut plan.steps {
        if matches!(&step.action, TxAction::Erase) {
            continue;
        }
        let source = if let Some(source) = catalog.find_source(&step.package) {
            source
        } else if let Some(filename) = catalog.source_name(&step.package) {
            let media = catalog.media_for(&step.package.media).ok_or_else(|| {
                anyhow::anyhow!("medium '{}' is not configured", step.package.media)
            })?;
            let downloader = RoutingDownloader::new();
            let policy = DownloadPolicy {
                retry_delay: std::time::Duration::from_millis(200),
                ..DownloadPolicy::default()
            };
            let mut progress = SilentProgress;
            fetch_package_into(
                media,
                filename,
                cache_dir,
                &downloader,
                &policy,
                &mut progress,
            )?
        } else {
            bail!(
                "package file for {} was not found in {}; run media update or cache the RPM",
                step.package.nevra,
                step.package.media
            );
        };
        step.source = Some(source);
    }
    Ok(())
}

fn verify_sources(
    plan: &TxPlan,
    config: &AppConfig,
    catalog: &Catalog,
    no_verify_rpm: bool,
) -> Result<()> {
    if no_verify_rpm {
        return Ok(());
    }
    let mut verifier = RpmCliVerifier::new();
    if let Some(root) = config.root() {
        verifier = verifier.with_root(root);
    }
    for step in &plan.steps {
        if matches!(&step.action, TxAction::Erase) {
            continue;
        }
        if let Some(source) = &step.source {
            let key_ids = catalog
                .media_for(&step.package.media)
                .map(|media| media.key_ids.as_slice())
                .unwrap_or(&[]);
            verifier.verify(source, key_ids)?;
        }
    }
    Ok(())
}

fn make_install_options(options: &NativeOptions<'_>, test_only: bool) -> InstallOptions {
    InstallOptions {
        test_only,
        replace_pkgs: options.replace_pkgs,
        replace_files: options.replace_files,
        old_package: options.old_package,
        allow_nodeps: options.allow_nodeps,
        just_db: options.just_db,
        no_scripts: options.no_scripts,
        exclude_docs: options.exclude_docs,
        no_clean: options.no_clean,
        no_verify_rpm: options.no_verify_rpm,
        nolock: options.nolock,
        wait_lock: options.wait_lock,
    }
}

fn print_test_header(plan: &TxPlan, installed: &[InstalledPkg], cache_dir: &Path) {
    let mut out = String::new();
    push_already_installed(&mut out, plan, installed);
    out.push_str("\n\n");

    let sources: Vec<&Path> = plan
        .steps
        .iter()
        .filter(|step| !matches!(&step.action, TxAction::Erase))
        .filter_map(|step| step.source.as_deref())
        .collect();
    if !sources.is_empty() {
        let common = sources
            .iter()
            .all(|source| source.parent() == Some(cache_dir));
        if common {
            let names: Vec<String> = sources
                .iter()
                .filter_map(|source| source.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect();
            out.push_str(&format!(
                "installing {} from {}\n",
                names.join(" "),
                cache_dir.display()
            ));
        } else {
            for source in &sources {
                out.push_str(&format!("installing {}\n", source.display()));
            }
        }
    }
    out.push_str("Preparing...                     #####\n");
    print!("{out}");
}

pub(crate) fn confirm() -> Result<bool> {
    print!("Continue? (Y/n) ");
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Ok(false);
    }
    let answer = answer.trim().to_ascii_lowercase();
    Ok(answer.is_empty() || answer == "y" || answer == "yes" || answer == "д" || answer == "да")
}

fn id_without_epoch(id: &urpm_api::PkgId) -> String {
    let value = id.as_str();
    if let Some(colon) = value.rfind(':') {
        if let Some(dash) = value[..colon].rfind('-') {
            return format!("{}{}", &value[..dash + 1], &value[colon + 1..]);
        }
    }
    value.to_string()
}

struct SilentProgress;

impl ProgressSink for SilentProgress {
    fn start(&mut self, _label: &str, _total: Option<u64>) {}
    fn advance(&mut self, _bytes: u64) {}
    fn finish(&mut self) {}
}

fn append_patterns(target: &mut Vec<String>, value: Option<&str>) {
    if let Some(value) = value {
        target.extend(
            value
                .split([',', ' '])
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_string),
        );
    }
}

fn is_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes" | "д" | "да"
    )
}

fn push_already_installed(out: &mut String, plan: &TxPlan, installed: &[InstalledPkg]) {
    let names: Vec<String> = plan
        .already_installed
        .iter()
        .map(|id| {
            installed
                .iter()
                .find(|package| &package.id() == id)
                .map(urpm_catalog::installed_fullname)
                .unwrap_or_else(|| id_without_epoch(id))
        })
        .collect();
    match names.as_slice() {
        [] => {}
        [one] => out.push_str(&format!("Package {one} is already installed\n")),
        many => out.push_str(&format!(
            "Packages {} are already installed\n",
            many.join(", ")
        )),
    }
}

fn push_erasure_block(out: &mut String, plan: &TxPlan) {
    let erased: Vec<&TxStep> = plan
        .steps
        .iter()
        .filter(|step| matches!(&step.action, TxAction::Erase))
        .collect();
    if erased.is_empty() {
        return;
    }
    out.push_str("The following packages have to be removed for others to be upgraded:\n");
    for step in &erased {
        out.push_str(&format!("{}\n", urpm_catalog::fullname(&step.package)));
        if let Some(reason) = &step.reason {
            out.push_str(&format!(" ({reason})\n"));
        }
    }
}

pub(crate) fn render_plan(plan: &TxPlan, installed: &[InstalledPkg]) -> String {
    let mut out = String::new();
    if plan.steps.is_empty() {
        if plan.already_installed.is_empty() {
            out.push_str("Nothing to install or remove.\n");
        } else {
            push_already_installed(&mut out, plan, installed);
        }
        return out;
    }

    push_already_installed(&mut out, plan, installed);
    push_erasure_block(&mut out, plan);

    out.push_str(&format!(
        "{:<32} {:<14} {:<14} {:<10} {:<20} {:<10} {:<10} {}\n",
        "Package", "Version", "Release", "Arch", "Installed", "Action", "Size", "Medium"
    ));

    for step in &plan.steps {
        if matches!(&step.action, TxAction::Erase) {
            continue;
        }
        let package = &step.package;
        out.push_str(&format!(
            "{:<32} {:<14} {:<14} {:<10} {:<20} {:<10} {:<10} {}\n",
            package.nevra.name,
            package.nevra.evr.version,
            package.nevra.evr.release,
            package.nevra.arch,
            installed_version(installed, &package.nevra.name, &package.nevra.arch),
            action_label(&step.action),
            format_size(package.size),
            package.media
        ));
    }

    out
}

fn installed_version(installed: &[InstalledPkg], name: &str, arch: &str) -> String {
    installed
        .iter()
        .find(|package| package.nevra.name == name && package.nevra.arch == arch)
        .map(|package| format_evr(&package.nevra.evr))
        .unwrap_or_else(|| "-".to_string())
}

fn format_evr(evr: &Evr) -> String {
    evr.to_string()
}

fn action_label(action: &TxAction) -> &'static str {
    match action {
        TxAction::Install => "install",
        TxAction::Upgrade { .. } => "upgrade",
        TxAction::Downgrade { .. } => "downgrade",
        TxAction::Reinstall => "reinstall",
        TxAction::Erase => "erase",
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes / 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urpm_api::{Evr, Nevra, PackageMeta, PkgId, TxStep};

    fn package(name: &str, version: &str) -> PackageMeta {
        let nevra = Nevra::new(name, Evr::new(0, version, "1"), "x86_64");
        PackageMeta {
            id: PkgId::from(nevra.clone()),
            nevra,
            media: "Core".to_string(),
            size: 2048,
            group: None,
            disttag: None,
            distepoch: None,
            summary: String::new(),
            description: String::new(),
            requires: Vec::new(),
            provides: Vec::new(),
            conflicts: Vec::new(),
            obsoletes: Vec::new(),
            files: Vec::new(),
        }
    }

    fn step(action: TxAction, name: &str, version: &str) -> TxStep {
        TxStep {
            action,
            package: package(name, version),
            reason: None,
            source: None,
        }
    }

    #[test]
    fn renders_installed_column() {
        let installed = vec![InstalledPkg {
            nevra: Nevra::new("nano", Evr::new(0, "7.1", "1"), "x86_64"),
            size: 100,
            install_time: 0,
            vendor: None,
            disttag: None,
            distepoch: None,
            requires: Vec::new(),
            provides: Vec::new(),
            files: Vec::new(),
        }];
        let plan = TxPlan {
            steps: vec![
                step(
                    TxAction::Upgrade {
                        from: PkgId::new("nano-7.1-1.x86_64"),
                    },
                    "nano",
                    "7.2",
                ),
                step(TxAction::Install, "vim", "9.0"),
            ],
            total_download_size: 4096,
            total_install_size: 4096,
            already_installed: vec![PkgId::new("libc-2.0-1.x86_64")],
        };

        let table = render_plan(&plan, &installed);
        assert!(table.contains("Installed"));
        assert!(table.contains("nano"));
        assert!(table.contains("7.1-1"));
        assert!(table.contains("7.2"));
        assert!(table.contains("upgrade"));
        assert!(table.contains("libc-2.0-1.x86_64"));
    }

    #[test]
    fn appends_comma_separated_patterns() {
        let mut patterns = vec!["/^lib64sqlite3_0/".to_string()];
        append_patterns(&mut patterns, Some("nano, vim /^kvrt/"));
        assert_eq!(patterns, ["/^lib64sqlite3_0/", "nano", "vim", "/^kvrt/"]);
    }

    #[test]
    fn empty_plan_is_reported() {
        let text = render_plan(&TxPlan::default(), &[]);
        assert!(text.contains("Nothing to install"));
    }
}
