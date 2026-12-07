//! Structural RPMDB backend detection (ADR-001).
//!
//! Detection reads the database container magic; it never guesses from the
//! file name alone. The result selects a `db-*` plugin.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const BDB_HASH_MAGIC: u32 = 0x0006_1561;
const BDB_BTREE_MAGIC: u32 = 0x0005_3162;
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const NDB_MAGIC: &[u8; 4] = b"RpmP";

/// Detected RPMDB container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    BdbHash,
    BdbBtree,
    Sqlite,
    Ndb,
}

impl BackendKind {
    /// Plugin that implements this backend.
    pub fn plugin_name(self) -> &'static str {
        match self {
            Self::BdbHash | Self::BdbBtree => "db-bdb",
            Self::Sqlite => "db-sqlite",
            Self::Ndb => "db-ndb",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BdbHash => "bdb-hash",
            Self::BdbBtree => "bdb-btree",
            Self::Sqlite => "sqlite",
            Self::Ndb => "ndb",
        }
    }
}

/// Result of inspecting an RPMDB directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendDetection {
    pub kind: BackendKind,
    pub database: PathBuf,
    pub plugin: &'static str,
}

impl BackendDetection {
    fn new(kind: BackendKind, database: PathBuf) -> Self {
        Self {
            kind,
            database,
            plugin: kind.plugin_name(),
        }
    }
}

/// Inspects a known RPMDB directory for `Packages`, `rpmdb.sqlite`, or
/// `Packages.db`.
pub fn detect_rpmdb(dir: &Path) -> Result<BackendDetection, BackendError> {
    for name in ["rpmdb.sqlite", "Packages", "Packages.db"] {
        let path = dir.join(name);
        if path.is_file() {
            let kind = detect_file(&path)?;
            return Ok(BackendDetection::new(kind, path));
        }
    }
    Err(BackendError::NotFound {
        path: dir.to_path_buf(),
    })
}

/// Detects the container format of one database file.
pub fn detect_file(path: &Path) -> Result<BackendKind, BackendError> {
    let mut file = File::open(path).map_err(|source| BackendError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut head = [0u8; 64];
    let mut read = 0;
    while read < head.len() {
        let count = file
            .read(&mut head[read..])
            .map_err(|source| BackendError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if count == 0 {
            break;
        }
        read += count;
    }
    if read < 16 {
        return Err(BackendError::TooShort {
            path: path.to_path_buf(),
            len: read,
        });
    }
    classify(&head, path)
}

fn classify(head: &[u8; 64], path: &Path) -> Result<BackendKind, BackendError> {
    if &head[..16] == SQLITE_MAGIC {
        return Ok(BackendKind::Sqlite);
    }
    if &head[..4] == NDB_MAGIC {
        return Ok(BackendKind::Ndb);
    }

    let little = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);
    let big = u32::from_be_bytes([head[12], head[13], head[14], head[15]]);
    if little == BDB_HASH_MAGIC || big == BDB_HASH_MAGIC {
        return Ok(BackendKind::BdbHash);
    }
    if little == BDB_BTREE_MAGIC || big == BDB_BTREE_MAGIC {
        return Ok(BackendKind::BdbBtree);
    }

    Err(BackendError::Unknown {
        path: path.to_path_buf(),
        magic: head[..16].to_vec(),
    })
}

/// Backend detection failure.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("cannot read RPMDB file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("RPMDB file {path} is too short ({len} bytes)")]
    TooShort { path: PathBuf, len: usize },

    #[error("unknown RPMDB backend in {path} (magic {magic:02x?})")]
    Unknown { path: PathBuf, magic: Vec<u8> },

    #[error("no RPMDB file found in {path}")]
    NotFound { path: PathBuf },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("urpm-backend-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, name: &str, content: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn header_with_magic_at_12(magic: u32, little: bool) -> Vec<u8> {
        let mut data = vec![0u8; 64];
        let bytes = if little {
            magic.to_le_bytes()
        } else {
            magic.to_be_bytes()
        };
        data[12..16].copy_from_slice(&bytes);
        data
    }

    #[test]
    fn detects_bdb_hash_and_btree() {
        let dir = TempDir::new();
        let hash = dir.write("hash", &header_with_magic_at_12(BDB_HASH_MAGIC, true));
        let btree = dir.write("btree", &header_with_magic_at_12(BDB_BTREE_MAGIC, false));
        assert_eq!(detect_file(&hash).unwrap(), BackendKind::BdbHash);
        assert_eq!(detect_file(&btree).unwrap(), BackendKind::BdbBtree);
    }

    #[test]
    fn detects_sqlite_and_ndb() {
        let dir = TempDir::new();
        let sqlite = dir.write("sqlite", SQLITE_MAGIC);
        let mut ndb_data = vec![0u8; 64];
        ndb_data[..4].copy_from_slice(NDB_MAGIC);
        let ndb = dir.write("ndb", &ndb_data);
        assert_eq!(detect_file(&sqlite).unwrap(), BackendKind::Sqlite);
        assert_eq!(detect_file(&ndb).unwrap(), BackendKind::Ndb);
        assert_eq!(BackendKind::Sqlite.plugin_name(), "db-sqlite");
        assert_eq!(BackendKind::Ndb.plugin_name(), "db-ndb");
        assert_eq!(BackendKind::BdbBtree.plugin_name(), "db-bdb");
    }

    #[test]
    fn detects_directory_candidates() {
        let dir = TempDir::new();
        dir.write("Packages", &header_with_magic_at_12(BDB_BTREE_MAGIC, true));
        let detection = detect_rpmdb(dir.path()).unwrap();
        assert_eq!(detection.kind, BackendKind::BdbBtree);
        assert_eq!(detection.plugin, "db-bdb");
    }

    #[test]
    fn reports_unknown_and_missing() {
        let dir = TempDir::new();
        let bad = dir.write("bad", &[0u8; 64]);
        assert!(matches!(
            detect_file(&bad),
            Err(BackendError::Unknown { .. })
        ));
        assert!(matches!(
            detect_rpmdb(dir.path()),
            Err(BackendError::NotFound { .. })
        ));
    }

    #[test]
    fn rejects_short_files() {
        let dir = TempDir::new();
        let short = dir.write("short", b"abc");
        assert!(matches!(
            detect_file(&short),
            Err(BackendError::TooShort { .. })
        ));
    }
}
