//! Shared data types used by the domain, CLI, and plugins.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// `epoch:version-release`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Evr {
    pub epoch: u32,
    pub version: String,
    pub release: String,
}

impl Evr {
    pub fn new(epoch: u32, version: impl Into<String>, release: impl Into<String>) -> Self {
        Self {
            epoch,
            version: version.into(),
            release: release.into(),
        }
    }

    /// Parses `epoch:version-release`, `version-release`, or `version`.
    ///
    /// rpm5 may append a distepoch after the release
    /// (`version-release:distepoch`); it is ignored because `Evr` has no field
    /// for it.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.is_empty() || value == "(none)" {
            return None;
        }

        let (epoch, rest) = if let Some((left, right)) = value.split_once(':') {
            if let Ok(epoch) = left.parse::<u32>() {
                if right.contains('-')
                    || right
                        .chars()
                        .next()
                        .map(|ch| ch.is_ascii_digit())
                        .unwrap_or(false)
                {
                    (epoch, right)
                } else {
                    (0, left)
                }
            } else if left.contains('-') {
                // rpm5 encodes distepoch after the release: version-release:distepoch.
                (0, left)
            } else {
                (0, value)
            }
        } else {
            (0, value)
        };

        let (version, release) = rest.rsplit_once('-').unwrap_or((rest, ""));
        Some(Self::new(epoch, version, release))
    }
}

impl fmt::Display for Evr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.epoch == 0 {
            write!(f, "{}-{}", self.version, self.release)
        } else {
            write!(f, "{}:{}-{}", self.epoch, self.version, self.release)
        }
    }
}

/// `name-epoch:version-release.arch`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Nevra {
    pub name: String,
    pub evr: Evr,
    pub arch: String,
}

impl Nevra {
    pub fn new(name: impl Into<String>, evr: Evr, arch: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            evr,
            arch: arch.into(),
        }
    }
}

impl fmt::Display for Nevra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.evr.epoch == 0 {
            write!(
                f,
                "{}-{}-{}.{}",
                self.name, self.evr.version, self.evr.release, self.arch
            )
        } else {
            write!(
                f,
                "{}-{}:{}-{}.{}",
                self.name, self.evr.epoch, self.evr.version, self.evr.release, self.arch
            )
        }
    }
}

/// Canonical package identifier: the NEVRA string.
///
/// A string is chosen deliberately: it is stable across processes and does not
/// need a shared arena manager like numeric indices.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PkgId(pub String);

impl PkgId {
    pub fn new(nevra: impl Into<String>) -> Self {
        Self(nevra.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PkgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<Nevra> for PkgId {
    fn from(value: Nevra) -> Self {
        Self(value.to_string())
    }
}

/// Comparison operator in a dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DepOp {
    Any,
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

impl fmt::Display for DepOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            DepOp::Any => "",
            DepOp::Eq => "=",
            DepOp::Lt => "<",
            DepOp::Le => "<=",
            DepOp::Gt => ">",
            DepOp::Ge => ">=",
        };
        f.write_str(s)
    }
}

/// Dependency kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DepKind {
    Requires,
    Provides,
    Conflicts,
    Obsoletes,
    Recommends,
    Suggests,
    Supplements,
    Enhances,
}

/// Package dependency.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Dep {
    pub name: String,
    pub op: DepOp,
    pub evr: Option<Evr>,
    pub kind: DepKind,
    /// Original rpm dependency text, when it came from a backend query.
    ///
    /// rpm5 keeps the distepoch in requirement strings (`name == 1.2-3:0`),
    /// which `Evr` deliberately drops. Keeping the raw text lets user-facing
    /// diagnostics reproduce the reference wording exactly.
    #[serde(default)]
    pub raw: Option<String>,
}

impl Dep {
    pub fn requires(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            op: DepOp::Any,
            evr: None,
            kind: DepKind::Requires,
            raw: None,
        }
    }

    pub fn provides(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            op: DepOp::Any,
            evr: None,
            kind: DepKind::Provides,
            raw: None,
        }
    }
}

impl fmt::Display for Dep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.evr {
            Some(evr) if self.op != DepOp::Any => write!(f, "{} {} {}", self.name, self.op, evr),
            _ => f.write_str(&self.name),
        }
    }
}

/// Media source kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Local,
    Http,
    Ftp,
    Cdrom,
}

impl MediaKind {
    /// Infers the source kind from the URL scheme.
    pub fn from_url(url: &str) -> Self {
        if url.starts_with("http://") || url.starts_with("https://") {
            Self::Http
        } else if url.starts_with("ftp://") {
            Self::Ftp
        } else if url.starts_with("cdrom://") || url.starts_with("removable://") {
            Self::Cdrom
        } else {
            Self::Local
        }
    }
}

/// Media description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Media {
    pub name: String,
    pub url: String,
    pub kind: MediaKind,
    pub enabled: bool,
    pub update: bool,
    pub with_synthesis: bool,
    pub media_info_dir: Option<String>,
    pub key_ids: Vec<String>,
    pub mirrorlist: Option<String>,
    /// Raw options from `urpmi.cfg` that have no dedicated field.
    pub options: BTreeMap<String, String>,
    /// Config file that defined this media (for `--dump-config`).
    pub filename: Option<PathBuf>,
}

/// Package installed on the system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPkg {
    pub nevra: Nevra,
    pub size: u64,
    pub install_time: i64,
    pub vendor: Option<String>,
    pub disttag: Option<String>,
    /// RPM distepoch (for example `2016.1`), when known.
    #[serde(default)]
    pub distepoch: Option<String>,
    /// Requires reported by the backend; may be empty for read-only adapters.
    #[serde(default)]
    pub requires: Vec<Dep>,
    /// Provides reported by the backend; may be empty for read-only adapters.
    #[serde(default)]
    pub provides: Vec<Dep>,
    /// Owned files reported by the backend; may be empty for read-only adapters.
    #[serde(default)]
    pub files: Vec<String>,
}

impl InstalledPkg {
    pub fn id(&self) -> PkgId {
        PkgId::from(self.nevra.clone())
    }
}

/// Candidate package from media metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageMeta {
    pub id: PkgId,
    pub nevra: Nevra,
    pub media: String,
    pub size: u64,
    pub group: Option<String>,
    /// RPM disttag (for example `rosa`), when known.
    #[serde(default)]
    pub disttag: Option<String>,
    /// RPM distepoch (for example `2016.1`), when known.
    #[serde(default)]
    pub distepoch: Option<String>,
    pub summary: String,
    pub description: String,
    pub requires: Vec<Dep>,
    pub provides: Vec<Dep>,
    pub conflicts: Vec<Dep>,
    pub obsoletes: Vec<Dep>,
    pub files: Vec<String>,
}

impl PackageMeta {
    pub fn name(&self) -> &str {
        &self.nevra.name
    }
}

/// Action applied to a package in a transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TxAction {
    Install,
    Upgrade { from: PkgId },
    Downgrade { from: PkgId },
    Reinstall,
    Erase,
}

/// Single transaction step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxStep {
    pub action: TxAction,
    pub package: PackageMeta,
    pub reason: Option<String>,
    /// Local RPM path used for execution, when known.
    #[serde(default)]
    pub source: Option<PathBuf>,
}

/// Closed transaction plan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxPlan {
    pub steps: Vec<TxStep>,
    pub total_download_size: u64,
    pub total_install_size: u64,
    /// Installed dependencies that do not need changes.
    pub already_installed: Vec<PkgId>,
}

impl TxPlan {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// Dependency resolution options.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResolveOptions {
    pub skip: Vec<String>,
    pub prefer: Vec<String>,
    pub strict_arch: bool,
    pub keep_unused: bool,
    pub allow_nodeps: bool,
    pub downgrade: bool,
    pub auto_update: bool,
    pub media_filter: Option<String>,
}

/// Request to resolve explicit names/NEVRA.
#[derive(Debug, Clone)]
pub struct ResolveRequest<'a> {
    pub installed: &'a [InstalledPkg],
    pub candidates: &'a [PackageMeta],
    pub names: &'a [String],
    pub options: ResolveOptions,
}

/// Request to auto-select updates.
#[derive(Debug, Clone)]
pub struct AutoSelectRequest<'a> {
    pub installed: &'a [InstalledPkg],
    pub candidates: &'a [PackageMeta],
    pub options: ResolveOptions,
}

/// Digest algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DigestAlgorithm {
    Md5,
    Sha1,
    Sha256,
}

/// Expected file checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Digest {
    pub algorithm: DigestAlgorithm,
    pub hex: String,
}

/// Request passed to the transport plugin.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub destination: PathBuf,
    /// Resume offset; `0` starts from the beginning.
    pub resume_from: u64,
    pub expected_size: Option<u64>,
    pub expected_digest: Option<Digest>,
    pub timeout: Option<Duration>,
    pub headers: Vec<(String, String)>,
}

/// Transport result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOutcome {
    pub bytes: u64,
    pub resumed: bool,
    pub final_url: String,
}

/// Transport capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportCapabilities {
    pub resume: bool,
    pub range: bool,
    pub proxy: bool,
    pub tls: bool,
    pub ftp: bool,
}

/// Transaction execution flags.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallOptions {
    pub test_only: bool,
    pub replace_pkgs: bool,
    pub replace_files: bool,
    pub old_package: bool,
    pub allow_nodeps: bool,
    pub just_db: bool,
    pub no_scripts: bool,
    pub exclude_docs: bool,
    pub no_clean: bool,
    pub no_verify_rpm: bool,
    pub nolock: bool,
    pub wait_lock: bool,
}

/// Plan ready for execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPlan {
    pub plan: TxPlan,
    pub options: InstallOptions,
}

/// Execution report.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallReport {
    pub installed: Vec<PkgId>,
    pub removed: Vec<PkgId>,
    pub warnings: Vec<String>,
    pub script_failures: Vec<String>,
}

/// Result of checking package signatures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureReport {
    pub path: PathBuf,
    pub key_ids: Vec<String>,
    pub details: String,
}

/// Process exit code.
///
/// Exact values for every branch are fixed by `CLI-3` in stage 6; only the base
/// semantic constants are defined here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitCode(pub i32);

impl ExitCode {
    pub const SUCCESS: Self = Self(0);
    pub const FAILURE: Self = Self(1);
    pub const USAGE: Self = Self(2);
}

impl From<ExitCode> for i32 {
    fn from(value: ExitCode) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evr_display_omits_zero_epoch() {
        assert_eq!(Evr::new(0, "1.2", "3").to_string(), "1.2-3");
        assert_eq!(Evr::new(2, "1.2", "3").to_string(), "2:1.2-3");
    }

    #[test]
    fn nevra_display_matches_rpm() {
        let nevra = Nevra::new("nano", Evr::new(0, "7.2", "1"), "x86_64");
        assert_eq!(nevra.to_string(), "nano-7.2-1.x86_64");
        assert_eq!(PkgId::from(nevra).as_str(), "nano-7.2-1.x86_64");
    }

    #[test]
    fn evr_parse_handles_epoch_and_distepoch() {
        assert_eq!(Evr::parse("1.2-3").unwrap(), Evr::new(0, "1.2", "3"));
        assert_eq!(Evr::parse("1:2.0-1").unwrap(), Evr::new(1, "2.0", "1"));
        assert_eq!(Evr::parse("1.5.6-1:11").unwrap(), Evr::new(0, "1.5.6", "1"));
        assert_eq!(
            Evr::parse("1.4.3-1:2016.1").unwrap(),
            Evr::new(0, "1.4.3", "1")
        );
        assert_eq!(Evr::parse("2.0").unwrap(), Evr::new(0, "2.0", ""));
        assert!(Evr::parse("(none)").is_none());
    }

    #[test]
    fn dep_display_with_operator() {
        let dep = Dep {
            name: "libfoo".into(),
            op: DepOp::Ge,
            evr: Some(Evr::new(0, "1.0", "1")),
            kind: DepKind::Requires,
            raw: None,
        };
        assert_eq!(dep.to_string(), "libfoo >= 1.0-1");
    }
}
