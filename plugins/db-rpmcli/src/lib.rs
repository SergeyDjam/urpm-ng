//! Read-only RPMDB adapter backed by the `rpm` command line.
//!
//! This adapter is a transitional backend for stage 2 and a fallback when the
//! native BDB plugin is unavailable. It cannot write to the database and does
//! not provide locking, so it is not suitable for transactions.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use urpm_api::{
    DbMode, Dep, DepKind, DepOp, Evr, InstalledPkg, Nevra, Result, RpmDb, RpmDbConn, UrpmError,
};

/// Default RPMDB directory.
pub const DEFAULT_RPMDB_PATH: &str = "/var/lib/rpm";

/// Query format used for every read. Missing tags are rendered as `(none)`.
pub const QUERY_FORMAT: &str = "%{NAME}\\t%{EPOCH}\\t%{VERSION}\\t%{RELEASE}\\t%{ARCH}\\t%{SIZE}\\t%{INSTALLTIME}\\t%{VENDOR}\\t%{DISTTAG}\\t%{REQUIRENAME}\\t%{REQUIREFLAGS}\\t%{REQUIREVERSION}\\t%{PROVIDENAME}\\t%{PROVIDEFLAGS}\\t%{PROVIDEVERSION}\\t%{DISTEPOCH}\\n";

/// RPMDB adapter that shells out to `rpm`.
#[derive(Debug, Clone)]
pub struct RpmCliDb {
    binary: PathBuf,
    root: Option<PathBuf>,
}

impl Default for RpmCliDb {
    fn default() -> Self {
        Self::new()
    }
}

impl RpmCliDb {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("rpm"),
            root: None,
        }
    }

    /// Overrides the `rpm` executable, mainly for tests.
    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    /// Sets `--root` for all invocations.
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    fn base_args(&self, dbpath: &Path, args: &mut Vec<OsString>) {
        if let Some(root) = &self.root {
            args.push(OsString::from("--root"));
            args.push(root.as_os_str().to_os_string());
        } else if dbpath != Path::new(DEFAULT_RPMDB_PATH) {
            args.push(OsString::from("--dbpath"));
            args.push(dbpath.as_os_str().to_os_string());
        }
    }

    fn execute(&self, dbpath: &Path, args: &[OsString]) -> Result<Output> {
        let mut all = Vec::with_capacity(args.len() + 4);
        self.base_args(dbpath, &mut all);
        all.extend_from_slice(args);

        Command::new(&self.binary)
            .args(&all)
            .output()
            .map_err(|err| {
                UrpmError::RpmDb(format!("failed to run {}: {err}", self.binary.display()))
            })
    }

    /// Lists files owned by one installed package via `rpm -ql`.
    ///
    /// RPM does not accept an epoch in the query argument, so the NVRA form is
    /// used first and the bare name as a fallback for unusual databases.
    pub fn list_files(&self, dbpath: &Path, package: &InstalledPkg) -> Result<Vec<String>> {
        let nvra = format!(
            "{}-{}-{}.{}",
            package.nevra.name,
            package.nevra.evr.version,
            package.nevra.evr.release,
            package.nevra.arch
        );
        let mut last_error = None;
        for argument in [nvra, package.nevra.name.clone()] {
            let output = self.execute(
                dbpath,
                &[OsString::from("-ql"), OsString::from(argument.clone())],
            )?;
            if output.status.success() {
                return Ok(String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_string)
                    .collect());
            }
            last_error = Some((argument, output));
        }

        let (argument, output) = last_error.expect("at least one query argument");
        Err(UrpmError::RpmDb(format!(
            "rpm -ql {argument} failed ({}): {}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }

    /// Returns requirements that are scriptlet-only (`Requires(post)` etc.).
    ///
    /// The text form of `rpm -q --requires` loses the sense flags, while the
    /// XML query exposes the full `Requireflags` array.
    pub fn scriptlet_requires(
        &self,
        dbpath: &Path,
        package: &InstalledPkg,
    ) -> Result<HashSet<String>> {
        let nvra = format!(
            "{}-{}-{}.{}",
            package.nevra.name,
            package.nevra.evr.version,
            package.nevra.evr.release,
            package.nevra.arch
        );
        let mut last_error = None;
        for argument in [nvra, package.nevra.name.clone()] {
            let output = self.execute(
                dbpath,
                &[
                    OsString::from("-q"),
                    OsString::from("--xml"),
                    OsString::from(argument.clone()),
                ],
            )?;
            if output.status.success() {
                return Ok(parse_scriptlet_requires(&String::from_utf8_lossy(
                    &output.stdout,
                )));
            }
            last_error = Some((argument, output));
        }

        let (argument, output) = last_error.expect("at least one query argument");
        Err(UrpmError::RpmDb(format!(
            "rpm -q --xml {argument} failed ({}): {}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }

    fn query_lines(
        &self,
        dbpath: &Path,
        package: &str,
        flag: &str,
        kind: DepKind,
    ) -> Result<Vec<Dep>> {
        let output = self.execute(
            dbpath,
            &[
                OsString::from("-q"),
                OsString::from(flag),
                OsString::from(package),
            ],
        )?;
        if !output.status.success() {
            return Err(UrpmError::RpmDb(format!(
                "rpm -q {flag} {package} failed ({}): {}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(parse_dep_lines(
            &String::from_utf8_lossy(&output.stdout),
            kind,
        ))
    }

    fn query(&self, dbpath: &Path, args: &[OsString]) -> Result<Vec<InstalledPkg>> {
        let output = self.execute(dbpath, args)?;
        if !output.status.success() {
            return Err(UrpmError::RpmDb(format!(
                "rpm query failed ({}): {}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        parse_packages(&output.stdout)
    }
}

impl RpmDb for RpmCliDb {
    fn open(&self, path: &Path, mode: DbMode) -> Result<Box<dyn RpmDbConn>> {
        if mode == DbMode::ReadWrite {
            return Err(UrpmError::RpmDb(
                "db-rpmcli is read-only; use db-bdb for writes".to_string(),
            ));
        }

        let packages = self.query(
            path,
            &[
                OsString::from("-qa"),
                OsString::from("--qf"),
                OsString::from(QUERY_FORMAT),
            ],
        )?;

        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, package) in packages.iter().enumerate() {
            by_name
                .entry(package.nevra.name.clone())
                .or_default()
                .push(index);
        }

        Ok(Box::new(RpmCliConn {
            db: self.clone(),
            dbpath: path.to_path_buf(),
            packages,
            by_name,
        }))
    }
}

struct RpmCliConn {
    db: RpmCliDb,
    dbpath: PathBuf,
    packages: Vec<InstalledPkg>,
    by_name: HashMap<String, Vec<usize>>,
}

impl RpmDbConn for RpmCliConn {
    fn find_by_name(&self, name: &str) -> Result<Vec<InstalledPkg>> {
        let Some(indices) = self.by_name.get(name) else {
            return Ok(Vec::new());
        };
        Ok(indices
            .iter()
            .map(|&index| self.packages[index].clone())
            .collect())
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
        let output = self.db.execute(
            &self.dbpath,
            &[
                OsString::from("-q"),
                OsString::from("-f"),
                OsString::from(path),
                OsString::from("--qf"),
                OsString::from(QUERY_FORMAT),
            ],
        )?;

        if !output.status.success() {
            // rpm exits with 1 when the file is not owned by any package.
            if output.status.code() == Some(1) {
                return Ok(Vec::new());
            }
            return Err(UrpmError::RpmDb(format!(
                "rpm file query failed ({}): {}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }

        parse_packages(&output.stdout)
    }

    fn files_of(&self, package: &InstalledPkg) -> Result<Vec<String>> {
        self.db.list_files(&self.dbpath, package)
    }

    fn details_of(&self, package: &InstalledPkg) -> Result<(Vec<Dep>, Vec<Dep>, Vec<String>)> {
        // Querying by package name is accepted by RPM5 even when the full
        // NEVRA contains an epoch or disttag.
        let query_name = package.nevra.name.clone();
        let requires =
            self.db
                .query_lines(&self.dbpath, &query_name, "--requires", DepKind::Requires)?;
        let provides =
            self.db
                .query_lines(&self.dbpath, &query_name, "--provides", DepKind::Provides)?;
        let files = package.files.clone();
        Ok((requires, provides, files))
    }

    fn file_capabilities(&self) -> Result<Vec<(String, Vec<String>)>> {
        let output = self.db.execute(
            &self.dbpath,
            &[
                OsString::from("-qa"),
                OsString::from("--qf"),
                OsString::from("%{NAME}\\t%{FILENAMES}\\n"),
            ],
        )?;
        if !output.status.success() {
            return Err(UrpmError::RpmDb(format!(
                "rpm file list query failed ({}): {}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }

        let mut result = Vec::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Some((name, files)) = line.split_once('\t') else {
                continue;
            };
            let mut capabilities = Vec::new();
            for file in files.split_whitespace() {
                let base = file.rsplit('/').next().unwrap_or(file);
                if !base.starts_with("lib") || !base.contains(".so") {
                    continue;
                }
                capabilities.push(format!("{base}()(64bit)"));
                capabilities.push(base.to_string());
            }
            if !capabilities.is_empty() {
                capabilities.sort();
                capabilities.dedup();
                result.push((name.to_string(), capabilities));
            }
        }
        Ok(result)
    }

    fn what_provides(&self, capability: &str) -> Result<Vec<InstalledPkg>> {
        let output = self.db.execute(
            &self.dbpath,
            &[
                OsString::from("-q"),
                OsString::from("--whatprovides"),
                OsString::from(capability),
                OsString::from("--qf"),
                OsString::from(QUERY_FORMAT),
            ],
        )?;
        if !output.status.success() {
            if output.status.code() == Some(1) {
                return Ok(Vec::new());
            }
            return Err(UrpmError::RpmDb(format!(
                "rpm --whatprovides {capability} failed ({}): {}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        parse_packages(&output.stdout)
    }

    fn is_writable(&self) -> bool {
        false
    }
}

fn parse_packages(stdout: &[u8]) -> Result<Vec<InstalledPkg>> {
    let text = String::from_utf8_lossy(stdout);
    let mut packages = Vec::new();

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }

        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 15 && fields.len() != 16 {
            return Err(UrpmError::RpmDb(format!(
                "unexpected rpm query output ({} fields): {line:?}",
                fields.len()
            )));
        }

        let nevra = Nevra::new(
            fields[0].to_string(),
            Evr::new(
                parse_epoch(fields[1])?,
                fields[2].to_string(),
                fields[3].to_string(),
            ),
            // rpm prints a missing ARCH tag as `(none)`; the reference treats
            // it as an empty arch (for example, gpg-pubkey).
            if fields[4] == "(none)" {
                String::new()
            } else {
                fields[4].to_string()
            },
        );

        packages.push(InstalledPkg {
            nevra,
            size: parse_u64(fields[5], "SIZE")?,
            install_time: parse_i64(fields[6], "INSTALLTIME")?,
            vendor: optional(fields[7]),
            disttag: optional(fields[8]),
            distepoch: optional(fields.get(15).copied().unwrap_or("")),
            requires: parse_deps(fields[9], fields[10], fields[11], DepKind::Requires),
            provides: parse_deps(fields[12], fields[13], fields[14], DepKind::Provides),
            files: Vec::new(),
        });
    }

    packages.sort_by_cached_key(|package| package.nevra.to_string());
    Ok(packages)
}

fn parse_epoch(value: &str) -> Result<u32> {
    let value = value.trim();
    if value.is_empty() || value == "(none)" {
        return Ok(0);
    }
    value
        .parse::<u32>()
        .map_err(|err| UrpmError::RpmDb(format!("invalid EPOCH value {value:?}: {err}")))
}

fn parse_u64(value: &str, tag: &str) -> Result<u64> {
    let value = value.trim();
    if value.is_empty() || value == "(none)" {
        return Ok(0);
    }
    value
        .parse::<u64>()
        .map_err(|err| UrpmError::RpmDb(format!("invalid {tag} value {value:?}: {err}")))
}

fn parse_i64(value: &str, tag: &str) -> Result<i64> {
    let value = value.trim();
    if value.is_empty() || value == "(none)" {
        return Ok(0);
    }
    value
        .parse::<i64>()
        .map_err(|err| UrpmError::RpmDb(format!("invalid {tag} value {value:?}: {err}")))
}

fn parse_dep_lines(text: &str, kind: DepKind) -> Vec<Dep> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?;
            let op = match parts.next() {
                Some("=") | Some("==") => DepOp::Eq,
                Some("<") => DepOp::Lt,
                Some("<=") => DepOp::Le,
                Some(">") => DepOp::Gt,
                Some(">=") => DepOp::Ge,
                _ => DepOp::Any,
            };
            let evr = parts.next().and_then(Evr::parse);
            Some(Dep {
                name: name.to_string(),
                op: if evr.is_some() { op } else { DepOp::Any },
                evr,
                kind,
                raw: Some(line.trim().to_string()),
            })
        })
        .collect()
}

fn parse_deps(names: &str, flags: &str, versions: &str, kind: DepKind) -> Vec<Dep> {
    let names = split_array(names);
    let flags = split_array(flags);
    let versions = split_array(versions);

    names
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let name = name.trim();
            if name.is_empty() || name == "(none)" {
                return None;
            }
            let flag = flags
                .get(index)
                .map(|value| value.trim())
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            let op = flag_operator(flag);
            let evr = versions.get(index).and_then(|value| Evr::parse(value));
            Some(Dep {
                name: name.to_string(),
                op: if evr.is_some() { op } else { DepOp::Any },
                evr,
                kind,
                raw: None,
            })
        })
        .collect()
}

fn split_array(value: &str) -> Vec<&str> {
    if value.is_empty() || value == "(none)" {
        return Vec::new();
    }
    if value.contains(',') {
        let mut parts: Vec<&str> = value.split(',').collect();
        if parts.last() == Some(&"") {
            parts.pop();
        }
        parts
    } else {
        // rpm5 emits space-separated arrays. Splitting on a single space keeps
        // empty version entries aligned with names and flags.
        value.split(' ').collect()
    }
}

fn flag_operator(flags: u64) -> DepOp {
    match (flags >> 1) & 0x7 {
        1 => DepOp::Lt,
        2 => DepOp::Gt,
        4 => DepOp::Eq,
        5 => DepOp::Le,
        6 => DepOp::Ge,
        _ => DepOp::Any,
    }
}

fn optional(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value == "(none)" {
        None
    } else {
        Some(value.to_string())
    }
}

fn nevra_matches(package: &Nevra, query: &str) -> bool {
    if package.to_string() == query {
        return true;
    }
    let with_epoch = format!(
        "{}-{}:{}-{}.{}",
        package.name, package.evr.epoch, package.evr.version, package.evr.release, package.arch
    );
    with_epoch == query
}

/// `RPMSENSE_PREREQ|SCRIPT_PREUN|SCRIPT_PRE|SCRIPT_POSTUN|SCRIPT_POST`.
const SCRIPTLET_MASK: u64 = 64 | 512 | 1024 | 2048 | 4096;

fn parse_scriptlet_requires(xml: &str) -> HashSet<String> {
    let Some(names_block) = xml_tag_block(xml, "Requirename") else {
        return HashSet::new();
    };
    let names = xml_strings(names_block);
    let flags = xml_tag_block(xml, "Requireflags")
        .map(xml_integers)
        .unwrap_or_default();

    names
        .into_iter()
        .zip(flags)
        .filter(|(_, flags)| flags & SCRIPTLET_MASK != 0)
        .map(|(name, _)| name)
        .collect()
}

fn xml_tag_block<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let marker = format!("name=\"{tag}\"");
    let start = xml.find(&marker)?;
    let rest = &xml[start..];
    let end = rest.find("</rpmTag>")?;
    Some(&rest[..end])
}

fn xml_strings(block: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut rest = block;
    while let Some(start) = rest.find("<string>") {
        let after = &rest[start + "<string>".len()..];
        let Some(end) = after.find("</string>") else {
            break;
        };
        values.push(unescape_xml(&after[..end]));
        rest = &after[end + "</string>".len()..];
    }
    values
}

fn xml_integers(block: &str) -> Vec<u64> {
    let mut values = Vec::new();
    let mut rest = block;
    while let Some(start) = rest.find("<integer") {
        let after = &rest[start + "<integer".len()..];
        if let Some(empty) = after.strip_prefix("/>") {
            values.push(0);
            rest = empty;
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        let value_rest = &after[gt + 1..];
        let Some(end) = value_rest.find("</integer>") else {
            break;
        };
        values.push(value_rest[..end].trim().parse().unwrap_or(0));
        rest = &value_rest[end + "</integer>".len()..];
    }
    values
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_missing_tags() {
        let input = b"nano\t(none)\t7.2\t1\tx86_64\t456\t1700000001\t(none)\t(none)\tlibc,\t8,\t2.0-1,\tnano,\t8,\t7.2-1,\t2016.1\n";
        let packages = parse_packages(input).unwrap();
        assert_eq!(packages.len(), 1);
        let package = &packages[0];
        assert_eq!(package.nevra.name, "nano");
        assert_eq!(package.nevra.evr.epoch, 0);
        assert_eq!(package.size, 456);
        assert_eq!(package.vendor, None);
        assert_eq!(package.disttag, None);
        assert_eq!(package.requires[0].name, "libc");
        assert_eq!(package.requires[0].op, DepOp::Eq);
        assert_eq!(package.provides[0].name, "nano");
        assert_eq!(package.distepoch.as_deref(), Some("2016.1"));
        assert!(package.files.is_empty());
    }

    #[test]
    fn keeps_empty_array_entries_aligned() {
        let input = b"glibc\t0\t2.24\t11\tx86_64\t0\t0\t(none)\t(none)\tlibc.so.6()(64bit) libm.so.6()(64bit)\t0 8\t 2.0-1\tlibc.so.6()(64bit) libm.so.6()(64bit)\t0 8\t 2.24-11\t(none)\n";
        let packages = parse_packages(input).unwrap();
        let package = &packages[0];
        assert_eq!(package.requires.len(), 2);
        assert_eq!(package.requires[0].name, "libc.so.6()(64bit)");
        assert!(package.requires[0].evr.is_none());
        assert_eq!(package.requires[1].name, "libm.so.6()(64bit)");
        assert_eq!(package.requires[1].evr.as_ref().unwrap().version, "2.0");
    }

    #[test]
    fn parses_real_rpm5_arrays_without_files() {
        let input = b"filesystem\t(none)\t2.1.9\t40\tx86_64\t0\t1587052589\tROSA\trosa\trpmlib(BuiltinLuaScripts)\t16777226\t4.2.2-1\tshould-restart\t8\tsystem\n";
        let packages = parse_packages(input).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].nevra.name, "filesystem");
        assert_eq!(packages[0].requires[0].name, "rpmlib(BuiltinLuaScripts)");
        assert_eq!(packages[0].provides[0].name, "should-restart");
        assert!(packages[0].files.is_empty());
    }

    #[test]
    fn rejects_malformed_lines() {
        assert!(parse_packages(b"broken\n").is_err());
        assert!(parse_packages(b"nano\tx\t7\t1\tx86_64\t1\t1\tv\td\n").is_err());
    }

    #[test]
    fn parses_scriptlet_requires_from_xml() {
        let xml = r#"
  <rpmTag name="Requirename">
        <string>desktop-common-data</string>
        <string>dracut</string>
        <string>libc.so.6()(64bit)</string>
  </rpmTag>
  <rpmTag name="Requireflags">
        <integer/>
        <integer>1024</integer>
        <integer>16384</integer>
  </rpmTag>
"#;
        let scriptlets = parse_scriptlet_requires(xml);
        assert!(scriptlets.contains("dracut"));
        assert!(!scriptlets.contains("desktop-common-data"));
        assert!(!scriptlets.contains("libc.so.6()(64bit)"));
    }

    #[test]
    fn nevra_accepts_optional_epoch() {
        let nevra = Nevra::new("bash", Evr::new(0, "5.1", "1"), "x86_64");
        assert!(nevra_matches(&nevra, "bash-5.1-1.x86_64"));
        assert!(nevra_matches(&nevra, "bash-0:5.1-1.x86_64"));
        assert!(!nevra_matches(&nevra, "bash-5.1-1.i686"));
    }
}
