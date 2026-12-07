//! Transaction executor based on the `rpm` command line.
//!
//! Planning stays in `urpm-tx`/`urpm-resolve`; this adapter only translates a
//! prepared plan into `rpm` arguments.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use urpm_api::{
    InstallOptions, InstallPlan, InstallReport, Installer, PkgId, ProgressSink, Result, TxAction,
    TxPlan, UrpmError,
};

#[derive(Debug, Clone)]
pub struct RpmCliInstaller {
    binary: PathBuf,
    root: Option<PathBuf>,
}

impl Default for RpmCliInstaller {
    fn default() -> Self {
        Self::new()
    }
}

impl RpmCliInstaller {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("rpm"),
            root: None,
        }
    }

    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    fn execute_args(&self, args: &[OsString]) -> Result<std::process::Output> {
        let mut command = Command::new(&self.binary);
        if let Some(root) = &self.root {
            command.arg("--root").arg(root);
        }
        command.args(args);
        if std::env::var_os("URPM_TX_DEBUG").is_some() {
            eprintln!(
                "tx-rpmcli: {} {}",
                self.binary.display(),
                args.iter()
                    .map(|arg| arg.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        command.output().map_err(|err| {
            UrpmError::Transaction(format!("failed to run {}: {err}", self.binary.display()))
        })
    }
}

impl Installer for RpmCliInstaller {
    fn plan(&self, plan: &TxPlan, options: &InstallOptions) -> Result<InstallPlan> {
        if !options.test_only {
            for step in &plan.steps {
                if matches!(step.action, TxAction::Erase) {
                    continue;
                }
                let Some(source) = &step.source else {
                    return Err(UrpmError::Transaction(format!(
                        "missing package file for {}",
                        step.package.nevra
                    )));
                };
                if !source.is_file() {
                    return Err(UrpmError::Transaction(format!(
                        "package file {} does not exist",
                        source.display()
                    )));
                }
            }
        }

        Ok(InstallPlan {
            plan: plan.clone(),
            options: options.clone(),
        })
    }

    fn execute(
        &self,
        plan: &InstallPlan,
        progress: &mut dyn ProgressSink,
    ) -> Result<InstallReport> {
        let mut report = InstallReport::default();
        if plan.options.test_only {
            // The resolver has already validated the plan. Do not invoke rpm
            // here: `rpm -U --test` opens the live BDB and can trigger
            // environment recovery, which must never happen during a
            // read-only golden run.
            for step in &plan.plan.steps {
                if !matches!(step.action, TxAction::Erase) {
                    report.installed.push(step.package.id.clone());
                }
            }
            return Ok(report);
        }

        for step in &plan.plan.steps {
            match &step.action {
                TxAction::Erase => {
                    progress.start(&step.package.nevra.to_string(), Some(0));
                    let args = erase_args(&step.package.nevra.name, &plan.options);
                    let output = self.execute_args(&args)?;
                    if !output.status.success() {
                        progress.finish();
                        return Err(transaction_error(&step.package.nevra.to_string(), &output));
                    }
                    progress.finish();
                    report.removed.push(step.package.id.clone());
                }
                action => {
                    let Some(source) = &step.source else {
                        return Err(UrpmError::Transaction(format!(
                            "missing package file for {}",
                            step.package.nevra
                        )));
                    };
                    progress.start(&step.package.nevra.to_string(), Some(step.package.size));
                    let args = install_args(source, action, &plan.options);
                    let output = self.execute_args(&args)?;
                    if !output.status.success() {
                        progress.finish();
                        return Err(transaction_error(&step.package.nevra.to_string(), &output));
                    }
                    progress.finish();
                    report.installed.push(step.package.id.clone());
                }
            }
        }

        Ok(report)
    }
}

fn erase_args(name: &str, options: &InstallOptions) -> Vec<OsString> {
    let mut args = vec![OsString::from("-e")];
    if options.allow_nodeps {
        args.push(OsString::from("--nodeps"));
    }
    if options.just_db {
        args.push(OsString::from("--justdb"));
    }
    if options.no_scripts {
        args.push(OsString::from("--noscripts"));
    }
    args.push(OsString::from(name));
    args
}

fn install_flags(options: &InstallOptions, action: &TxAction) -> Vec<OsString> {
    let mut args = Vec::new();
    if options.replace_pkgs || matches!(action, TxAction::Reinstall) {
        args.push(OsString::from("--replacepkgs"));
    }
    if options.replace_files {
        args.push(OsString::from("--replacefiles"));
    }
    if options.old_package || matches!(action, TxAction::Downgrade { .. }) {
        args.push(OsString::from("--oldpackage"));
    }
    if options.allow_nodeps {
        args.push(OsString::from("--nodeps"));
    }
    if options.just_db {
        args.push(OsString::from("--justdb"));
    }
    if options.no_scripts {
        args.push(OsString::from("--noscripts"));
    }
    if options.exclude_docs {
        args.push(OsString::from("--excludedocs"));
    }
    if options.no_clean {
        args.push(OsString::from("--noclean"));
    }
    // Signatures and digests are checked by sig-rpmcli before the
    // transaction; do not make rpm repeat that work inside the chroot.
    args.push(OsString::from("--nosignature"));
    args.push(OsString::from("--nodigest"));
    args
}

fn install_args(source: &Path, action: &TxAction, options: &InstallOptions) -> Vec<OsString> {
    let mut args = vec![OsString::from("-U")];
    args.extend(install_flags(options, action));
    args.push(source.as_os_str().to_os_string());
    args
}

fn transaction_error(package: &str, output: &std::process::Output) -> UrpmError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    UrpmError::Transaction(format!(
        "rpm failed for {package} ({}): {}",
        output.status.code().unwrap_or(-1),
        stderr.trim()
    ))
}

/// Convenience for callers that only need the package identifiers.
pub fn installed_ids(report: &InstallReport) -> Vec<PkgId> {
    report.installed.clone()
}

/// Returns `true` when the plan contains no steps.
pub fn is_empty(plan: &TxPlan) -> bool {
    plan.steps.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "urpm-tx-rpmcli-{tag}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct NullProgress;
    impl ProgressSink for NullProgress {
        fn start(&mut self, _label: &str, _total: Option<u64>) {}
        fn advance(&mut self, _bytes: u64) {}
        fn finish(&mut self) {}
    }

    fn fake_rpm(dir: &Path, exit: i32) -> PathBuf {
        let path = dir.join("rpm");
        fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$0.args\"\nexit {exit}\n"),
        )
        .unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        path
    }

    fn package(name: &str) -> urpm_api::PackageMeta {
        let nevra = urpm_api::Nevra::new(name, urpm_api::Evr::new(0, "1.0", "1"), "x86_64");
        urpm_api::PackageMeta {
            id: PkgId::from(nevra.clone()),
            nevra,
            media: "Core".to_string(),
            size: 100,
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

    fn plan(source: Option<PathBuf>) -> TxPlan {
        TxPlan {
            steps: vec![
                urpm_api::TxStep {
                    action: TxAction::Install,
                    package: package("new"),
                    reason: None,
                    source,
                },
                urpm_api::TxStep {
                    action: TxAction::Erase,
                    package: package("old"),
                    reason: None,
                    source: None,
                },
            ],
            total_download_size: 100,
            total_install_size: 100,
            already_installed: Vec::new(),
        }
    }

    #[test]
    fn plans_require_sources_for_install() {
        let installer = RpmCliInstaller::new();
        let err = installer
            .plan(&plan(None), &InstallOptions::default())
            .unwrap_err();
        assert!(err.to_string().contains("missing package file"));
    }

    #[test]
    fn executes_install_and_erase() {
        let dir = TempDir::new("exec");
        let rpm = fake_rpm(dir.path(), 0);
        let source = dir.path().join("new.rpm");
        fs::write(&source, b"").unwrap();
        let installer = RpmCliInstaller::new()
            .with_binary(rpm.clone())
            .with_root("/mnt/root");

        let prepared = installer
            .plan(&plan(Some(source)), &InstallOptions::default())
            .unwrap();
        let report = installer.execute(&prepared, &mut NullProgress).unwrap();
        assert_eq!(report.installed.len(), 1);
        assert_eq!(report.removed.len(), 1);

        let args = fs::read_to_string(format!("{}.args", rpm.display())).unwrap();
        assert!(args.contains("--root /mnt/root -U"));
        assert!(args.contains("-e old"));
    }

    #[test]
    fn test_mode_does_not_invoke_rpm() {
        let dir = TempDir::new("test");
        let rpm = fake_rpm(dir.path(), 0);
        let source = dir.path().join("new.rpm");
        fs::write(&source, b"").unwrap();
        let installer = RpmCliInstaller::new().with_binary(rpm.clone());
        let options = InstallOptions {
            test_only: true,
            ..InstallOptions::default()
        };

        let prepared = installer.plan(&plan(Some(source)), &options).unwrap();
        let report = installer.execute(&prepared, &mut NullProgress).unwrap();
        assert_eq!(report.installed.len(), 1);
        assert!(!Path::new(&format!("{}.args", rpm.display())).exists());
    }

    #[test]
    fn failed_rpm_is_reported() {
        let dir = TempDir::new("fail");
        let rpm = fake_rpm(dir.path(), 1);
        let source = dir.path().join("new.rpm");
        fs::write(&source, b"").unwrap();
        let installer = RpmCliInstaller::new().with_binary(rpm);
        let prepared = installer
            .plan(&plan(Some(source)), &InstallOptions::default())
            .unwrap();
        assert!(installer.execute(&prepared, &mut NullProgress).is_err());
    }
}
