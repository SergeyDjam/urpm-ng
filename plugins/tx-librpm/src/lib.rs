//! librpm transaction backend.
//!
//! `tx-rpmcli` shells out to `rpm`; this adapter calls librpm directly so
//! rpm5 keeps ownership of the BDB indexes, scriptlets and database locks.
//!
//! The C shim is built when `/usr/include/rpm/rpmcli.h` is available. Without
//! the rpm development package the crate is a stub returning `NoBackend`.

#![cfg_attr(not(tx_librpm), allow(dead_code, unused_imports))]

use std::ffi::CString;
use std::path::{Path, PathBuf};

use urpm_api::{
    InstallOptions, InstallPlan, InstallReport, Installer, PkgId, ProgressSink, Result, TxAction,
    TxPlan, UrpmError,
};

#[cfg(tx_librpm)]
mod ffi {
    use std::ffi::{c_char, c_int};

    extern "C" {
        pub fn urpm_librpm_run(
            root: *const c_char,
            test: c_int,
            justdb: c_int,
            noscripts: c_int,
            nodeps: c_int,
            excludedocs: c_int,
            replacepkgs: c_int,
            replacefiles: c_int,
            oldpackage: c_int,
            installs: *const *const c_char,
            install_count: c_int,
            erases: *const *const c_char,
            erase_count: c_int,
            error: *mut c_char,
            error_len: c_int,
        ) -> c_int;
    }
}

/// Whether this build has librpm support (rpm5 headers were available).
pub fn is_available() -> bool {
    cfg!(tx_librpm)
}

/// librpm transaction executor.
#[derive(Debug, Clone, Default)]
pub struct TxLibrpm {
    root: Option<PathBuf>,
}

impl TxLibrpm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }
}

impl Installer for TxLibrpm {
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
        #[cfg(not(tx_librpm))]
        {
            let _ = (plan, progress);
            Err(UrpmError::NoBackend { port: "installer" })
        }

        #[cfg(tx_librpm)]
        {
            execute_librpm(self.root.as_deref(), plan, progress)
        }
    }
}

#[cfg(tx_librpm)]
fn execute_librpm(
    root: Option<&Path>,
    plan: &InstallPlan,
    progress: &mut dyn ProgressSink,
) -> Result<InstallReport> {
    use std::ffi::c_char;
    use std::os::unix::ffi::OsStrExt;

    let mut report = InstallReport::default();
    let mut installs = Vec::new();
    let mut erases = Vec::new();

    for step in &plan.plan.steps {
        match &step.action {
            TxAction::Erase => {
                let nvra = nvra_string(&step.package.nevra);
                let nvra = CString::new(nvra)
                    .map_err(|_| UrpmError::Transaction("package name contains NUL".to_string()))?;
                erases.push(nvra);
            }
            _ => {
                let Some(source) = &step.source else {
                    return Err(UrpmError::Transaction(format!(
                        "missing package file for {}",
                        step.package.nevra
                    )));
                };
                let path = CString::new(source.as_os_str().as_bytes())
                    .map_err(|_| UrpmError::Transaction("package path contains NUL".to_string()))?;
                installs.push(path);
            }
        }
    }

    let root = root
        .map(|path| {
            CString::new(path.as_os_str().as_bytes())
                .map_err(|_| UrpmError::Transaction("root path contains NUL".to_string()))
        })
        .transpose()?;

    let install_ptrs: Vec<*const c_char> = installs.iter().map(|value| value.as_ptr()).collect();
    let erase_ptrs: Vec<*const c_char> = erases.iter().map(|value| value.as_ptr()).collect();

    let mut error = [0_i8; 1024];
    let options = &plan.options;
    let rc = unsafe {
        ffi::urpm_librpm_run(
            root.as_ref()
                .map_or(std::ptr::null(), |value| value.as_ptr()),
            flag(options.test_only),
            flag(options.just_db),
            flag(options.no_scripts),
            flag(options.allow_nodeps),
            flag(options.exclude_docs),
            flag(options.replace_pkgs),
            flag(options.replace_files),
            flag(options.old_package),
            install_ptrs.as_ptr(),
            install_ptrs.len() as i32,
            erase_ptrs.as_ptr(),
            erase_ptrs.len() as i32,
            error.as_mut_ptr(),
            error.len() as i32,
        )
    };

    if rc != 0 {
        let message = unsafe { std::ffi::CStr::from_ptr(error.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let message = if message.is_empty() {
            format!("librpm transaction failed (rc={rc})")
        } else {
            message
        };
        return Err(UrpmError::Transaction(message));
    }

    progress.start("librpm transaction", None);
    progress.finish();

    for step in &plan.plan.steps {
        match &step.action {
            TxAction::Erase => report.removed.push(step.package.id.clone()),
            _ => report.installed.push(step.package.id.clone()),
        }
    }
    Ok(report)
}

/// rpm5's `RPMTAG_NVRA` index does not include the epoch.
fn nvra_string(nevra: &urpm_api::Nevra) -> String {
    // rpm5 reports "pubkey" for headers without RPMTAG_ARCH (gpg-pubkey).
    let arch = if nevra.arch.is_empty() {
        "pubkey"
    } else {
        nevra.arch.as_str()
    };
    format!(
        "{}-{}-{}.{}",
        nevra.name, nevra.evr.version, nevra.evr.release, arch
    )
}

fn flag(value: bool) -> i32 {
    if value {
        1
    } else {
        0
    }
}

/// Convenience for tests that only need package identifiers.
pub fn installed_ids(report: &InstallReport) -> Vec<PkgId> {
    report.installed.clone()
}
