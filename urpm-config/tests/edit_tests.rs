use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use urpm_config::{add_media, remove_media};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("urpm-config-edit-{}-{unique}", std::process::id()));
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

#[test]
fn adds_and_removes_media_block() {
    let dir = TempDir::new();
    let path = dir.path().join("urpmi.cfg");
    fs::write(&path, "{\n  downloader: curl\n}\n\nCore http://a/ {\n}\n").unwrap();

    add_media(&path, "Extra", "http://b/").unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("Extra http://b/ {"));
    assert!(text.contains("downloader: curl"));

    assert!(remove_media(&path, "Core").unwrap());
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("Core http://a/"));
    assert!(text.contains("Extra http://b/"));
    assert!(text.contains("downloader: curl"));
}

#[test]
fn add_rejects_duplicate() {
    let dir = TempDir::new();
    let path = dir.path().join("urpmi.cfg");
    fs::write(&path, "Core http://a/ {\n}\n").unwrap();

    assert!(add_media(&path, "Core", "http://b/").is_err());
}

#[test]
fn remove_missing_is_false() {
    let dir = TempDir::new();
    let path = dir.path().join("urpmi.cfg");
    fs::write(&path, "Core http://a/ {\n}\n").unwrap();
    assert!(!remove_media(&path, "Missing").unwrap());
}
