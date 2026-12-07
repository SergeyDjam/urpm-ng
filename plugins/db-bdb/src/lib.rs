//! Berkeley DB backend for the rpm5 `Packages` database.
//!
//! Reading is done directly through `libdb`: the cursor yields
//! `(record-number, unloaded-header)` pairs, and the header blob is parsed by
//! `urpm-rpm-header`. No `rpm` process is involved.
//!
//! The descriptor is `db.h`; when it is unavailable the crate builds a stub
//! that returns [`UrpmError::NoBackend`].

#![cfg_attr(not(db_bdb), allow(dead_code, unused_imports))]

use std::collections::HashMap;
use std::path::Path;

use urpm_api::{
    DbMode, Dep, DepKind, DepOp, Evr, InstalledPkg, Nevra, Result, RpmDb, RpmDbConn, UrpmError,
};

#[cfg(db_bdb)]
mod ffi {
    use std::ffi::{c_char, c_int, c_void};

    #[repr(C)]
    pub struct UrpmBdb {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn urpm_bdb_open(home: *const c_char) -> *mut UrpmBdb;
        pub fn urpm_bdb_next(
            handle: *mut UrpmBdb,
            key: *mut *const c_void,
            key_len: *mut c_int,
            value: *mut *const c_void,
            value_len: *mut c_int,
        ) -> c_int;
        pub fn urpm_bdb_error(handle: *const UrpmBdb) -> *const c_char;
        pub fn urpm_bdb_close(handle: *mut UrpmBdb);
    }
}

/// Berkeley DB RPMDB adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct BdbDb;

impl BdbDb {
    pub fn new() -> Self {
        Self
    }
}

impl RpmDb for BdbDb {
    fn open(&self, path: &Path, mode: DbMode) -> Result<Box<dyn RpmDbConn>> {
        if mode == DbMode::ReadWrite {
            return Err(UrpmError::RpmDb(
                "db-bdb write support is not implemented yet".to_string(),
            ));
        }
        open_readonly(path)
    }
}

#[cfg(db_bdb)]
fn open_readonly(path: &Path) -> Result<Box<dyn RpmDbConn>> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::ptr;
    use std::slice;

    struct Handle(*mut ffi::UrpmBdb);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ffi::urpm_bdb_close(self.0) };
            }
        }
    }

    let home = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| UrpmError::RpmDb("RPMDB path contains a NUL byte".to_string()))?;

    let raw = unsafe { ffi::urpm_bdb_open(home.as_ptr()) };
    if raw.is_null() {
        return Err(UrpmError::RpmDb(
            "db_bdb: cannot allocate Berkeley DB handle".to_string(),
        ));
    }
    let handle = Handle(raw);

    let error = unsafe {
        let ptr = ffi::urpm_bdb_error(handle.0);
        if ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    if !error.is_empty() {
        return Err(UrpmError::RpmDb(format!("db_bdb: {error}")));
    }

    let mut packages = Vec::new();
    loop {
        let mut key_ptr: *const std::ffi::c_void = ptr::null();
        let mut key_len: std::ffi::c_int = 0;
        let mut value_ptr: *const std::ffi::c_void = ptr::null();
        let mut value_len: std::ffi::c_int = 0;

        let status = unsafe {
            ffi::urpm_bdb_next(
                handle.0,
                &mut key_ptr,
                &mut key_len,
                &mut value_ptr,
                &mut value_len,
            )
        };
        if status == 0 {
            break;
        }
        if status < 0 {
            let error = unsafe {
                CStr::from_ptr(ffi::urpm_bdb_error(handle.0))
                    .to_string_lossy()
                    .into_owned()
            };
            return Err(UrpmError::RpmDb(format!("db_bdb cursor: {error}")));
        }

        if value_ptr.is_null() || value_len <= 0 {
            continue;
        }
        let value = unsafe { slice::from_raw_parts(value_ptr as *const u8, value_len as usize) };

        let info = urpm_rpm_header::read_header_blob(Path::new("Packages"), value)
            .map_err(|err| UrpmError::RpmDb(format!("db_bdb header: {err}")))?;
        if info.name.is_empty() {
            continue;
        }
        packages.push(to_installed(&info));
    }

    Ok(Box::new(BdbConn::new(packages)))
}

#[cfg(not(db_bdb))]
fn open_readonly(_path: &Path) -> Result<Box<dyn RpmDbConn>> {
    Err(UrpmError::NoBackend { port: "rpmdb" })
}

struct BdbConn {
    packages: Vec<InstalledPkg>,
    by_name: HashMap<String, Vec<usize>>,
}

impl BdbConn {
    fn new(packages: Vec<InstalledPkg>) -> Self {
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, package) in packages.iter().enumerate() {
            by_name
                .entry(package.nevra.name.clone())
                .or_default()
                .push(index);
        }
        Self { packages, by_name }
    }
}

impl RpmDbConn for BdbConn {
    fn find_by_name(&self, name: &str) -> Result<Vec<InstalledPkg>> {
        Ok(self
            .by_name
            .get(name)
            .map(|indices| {
                indices
                    .iter()
                    .filter_map(|index| self.packages.get(*index).cloned())
                    .collect()
            })
            .unwrap_or_default())
    }

    fn find_by_nevra(&self, nevra: &str) -> Result<Option<InstalledPkg>> {
        Ok(self
            .packages
            .iter()
            .find(|package| nevra_matches(&package.nevra, nevra))
            .cloned())
    }

    fn iter_installed(&self, cb: &mut dyn FnMut(&InstalledPkg)) -> Result<()> {
        for package in &self.packages {
            cb(package);
        }
        Ok(())
    }

    fn file_providers(&self, path: &str) -> Result<Vec<InstalledPkg>> {
        Ok(self
            .packages
            .iter()
            .filter(|package| package.files.iter().any(|file| file == path))
            .cloned()
            .collect())
    }

    fn what_provides(&self, capability: &str) -> Result<Vec<InstalledPkg>> {
        Ok(self
            .packages
            .iter()
            .filter(|package| {
                package.nevra.name == capability
                    || package
                        .provides
                        .iter()
                        .any(|provided| provided.name == capability)
            })
            .cloned()
            .collect())
    }

    fn details_of(&self, package: &InstalledPkg) -> Result<(Vec<Dep>, Vec<Dep>, Vec<String>)> {
        Ok((
            package.requires.clone(),
            package.provides.clone(),
            package.files.clone(),
        ))
    }

    fn file_capabilities(&self) -> Result<Vec<(String, Vec<String>)>> {
        Ok(self
            .packages
            .iter()
            .filter(|package| !package.files.is_empty())
            .map(|package| (package.nevra.name.clone(), package.files.clone()))
            .collect())
    }

    fn is_writable(&self) -> bool {
        false
    }
}

fn to_installed(info: &urpm_rpm_header::RpmInfo) -> InstalledPkg {
    InstalledPkg {
        nevra: Nevra::new(
            info.name.clone(),
            Evr::new(
                info.epoch.unwrap_or(0),
                info.version.clone(),
                info.release.clone(),
            ),
            info.arch.clone(),
        ),
        size: info.size,
        install_time: info.install_time,
        vendor: info.vendor.clone(),
        disttag: info.disttag.clone(),
        distepoch: info.distepoch.clone(),
        requires: info
            .requires
            .iter()
            .filter_map(|entry| parse_dep(entry, DepKind::Requires))
            .collect(),
        provides: info
            .provides
            .iter()
            .filter_map(|entry| parse_dep(entry, DepKind::Provides))
            .collect(),
        files: info.files.clone(),
    }
}

fn parse_dep(entry: &str, kind: DepKind) -> Option<Dep> {
    let entry = entry.trim();
    if entry.is_empty() {
        return None;
    }

    let (name, mut rest) = match entry.find('[') {
        Some(index) => (&entry[..index], &entry[index..]),
        None => (entry, ""),
    };
    let mut name = name.trim().to_string();

    // URPM marks scriptlet requirements as `name[*]`.
    if name.ends_with("[*]") {
        name.truncate(name.len() - 3);
    }
    if rest.starts_with("[*]") {
        rest = &rest[3..];
    }

    let (op, evr) = if rest.starts_with('[') && rest.ends_with(']') {
        let inner = &rest[1..rest.len() - 1];
        let mut parts = inner.splitn(2, char::is_whitespace);
        let operator = parts.next().unwrap_or("");
        let version = parts.next().unwrap_or("").trim();
        let op = match operator {
            "==" => DepOp::Eq,
            "<" => DepOp::Lt,
            "<=" => DepOp::Le,
            ">" => DepOp::Gt,
            ">=" => DepOp::Ge,
            _ => DepOp::Any,
        };
        let evr = Evr::parse(version);
        (if evr.is_some() { op } else { DepOp::Any }, evr)
    } else {
        (DepOp::Any, None)
    };

    Some(Dep {
        name,
        op,
        evr,
        kind,
        raw: Some(entry.to_string()),
    })
}

fn nevra_matches(package: &Nevra, query: &str) -> bool {
    if package.to_string() == query {
        return true;
    }
    format!(
        "{}-{}:{}-{}.{}",
        package.name, package.evr.epoch, package.evr.version, package.evr.release, package.arch
    ) == query
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urpm_dependency_entries() {
        let dep = parse_dep("gzip[== 1.15]", DepKind::Requires).unwrap();
        assert_eq!(dep.name, "gzip");
        assert_eq!(dep.op, DepOp::Eq);
        assert_eq!(dep.evr.unwrap().version, "1.15");

        let scriptlet = parse_dep("dracut[*]", DepKind::Requires).unwrap();
        assert_eq!(scriptlet.name, "dracut");
        assert_eq!(scriptlet.op, DepOp::Any);

        let versioned_scriptlet = parse_dep("systemd[*][>= 230-14]", DepKind::Requires).unwrap();
        assert_eq!(versioned_scriptlet.name, "systemd");
        assert_eq!(versioned_scriptlet.op, DepOp::Ge);

        assert!(parse_dep("", DepKind::Requires).is_none());
    }

    #[cfg(db_bdb)]
    #[test]
    #[ignore = "reads the real /var/lib/rpm; run on the target system"]
    fn reads_real_rpmdb_and_matches_rpm_qa() {
        let db = BdbDb::new();
        let conn = db
            .open(Path::new("/var/lib/rpm"), DbMode::ReadOnly)
            .expect("open rpmdb");
        let mut packages = Vec::new();
        conn.iter_installed(&mut |package| packages.push(package.clone()))
            .unwrap();
        eprintln!("db-bdb read {} packages", packages.len());
        assert!(packages.len() > 10);

        let output = std::process::Command::new("rpm")
            .arg("-qa")
            .output()
            .expect("run rpm -qa");
        let expected = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        assert_eq!(packages.len(), expected);
    }

    #[test]
    fn missing_libdb_builds_a_stub() {
        #[cfg(not(db_bdb))]
        {
            let db = BdbDb::new();
            let result = db.open(Path::new("/var/lib/rpm"), DbMode::ReadOnly);
            assert!(matches!(result, Err(UrpmError::NoBackend { .. })));
        }
    }
}
