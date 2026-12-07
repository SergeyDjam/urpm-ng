pub mod config;
pub mod evr;
pub mod names;

pub use evr::{compare as compare_evr, compare_versions};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpmPackage {
    pub name: String,
    pub epoch: u32,
    pub version: String,
    pub release: String,
    pub arch: String,
    pub size: u64,
    pub summary: String,
    pub description: String,
    pub requires: Vec<String>,
    pub provides: Vec<String>,
    pub conflicts: Vec<String>,
    pub obsoletes: Vec<String>,
    pub files: Vec<String>,
}

impl RpmPackage {
    pub fn fullname(&self) -> String {
        format!(
            "{}-{}-{}.{}",
            self.name, self.version, self.release, self.arch
        )
    }
}

#[derive(Debug, Clone)]
pub struct Transaction {
    pub install: Vec<RpmPackage>,
    pub remove: Vec<RpmPackage>,
    pub size_delta: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repo {
    pub name: String,
    pub url: String,
    pub media_type: MediaType,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MediaType {
    Local,
    HTTP,
    FTP,
    CDROM,
}

impl MediaType {
    pub fn from_url(url: &str) -> Self {
        if url.starts_with("http://") || url.starts_with("https://") {
            MediaType::HTTP
        } else if url.starts_with("ftp://") {
            MediaType::FTP
        } else if url.starts_with("cdrom://") {
            MediaType::CDROM
        } else {
            MediaType::Local
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionType {
    Install,
    Remove,
}

#[derive(Debug, Clone)]
pub struct TransactionStep {
    pub pkg: RpmPackage,
    pub op: TransactionType,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedTransaction {
    pub steps: Vec<TransactionStep>,
    pub total_size: u64,
    pub to_install: Vec<RpmPackage>,
    pub to_remove: Vec<RpmPackage>,
}

pub type ProgressCallback = Box<dyn FnMut(ProgressInfo) + Send + 'static>;

#[derive(Debug, Clone)]
pub struct ProgressInfo {
    pub percent: f64,
    pub message: String,
    pub pkg_name: String,
}

#[derive(thiserror::Error, Debug)]
pub enum UrpmError {
    #[error("RPM database error: {0}")]
    RpmDb(String),
    #[error("dependency resolution failed: {0}")]
    DepResolution(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
