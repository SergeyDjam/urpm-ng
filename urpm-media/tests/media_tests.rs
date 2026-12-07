use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use urpm_api::{DigestAlgorithm, Media, MediaKind, ProgressSink};
use urpm_dl_file::FileDownloader;
use urpm_download::{digest_bytes, DownloadPolicy};
use urpm_media::{fetch_package, local_dir_for, update_all, update_media};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("urpm-media-{tag}-{}-{unique}", std::process::id()));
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

fn media(name: &str, url: &str) -> Media {
    Media {
        name: name.to_string(),
        url: url.to_string(),
        kind: MediaKind::Http,
        enabled: true,
        update: true,
        with_synthesis: true,
        media_info_dir: Some("media_info".to_string()),
        key_ids: Vec::new(),
        mirrorlist: None,
        options: BTreeMap::new(),
        filename: None,
    }
}

fn policy() -> DownloadPolicy {
    DownloadPolicy {
        retries: 0,
        retry_delay: Duration::ZERO,
        resume: true,
        verify: true,
        atomic: true,
    }
}

fn fixture(remote: &Path, content: &[u8]) -> String {
    let media_info = remote.join("media_info");
    fs::create_dir_all(&media_info).unwrap();
    fs::write(media_info.join("synthesis.hdlist.cz"), content).unwrap();
    let md5 = digest_bytes(content, DigestAlgorithm::Md5);
    fs::write(
        media_info.join("MD5SUM"),
        format!("{md5}  synthesis.hdlist.cz\n"),
    )
    .unwrap();
    md5
}

#[test]
fn downloads_changed_metadata_and_skips_unchanged() {
    let remote = TempDir::new("remote");
    let cache = TempDir::new("cache");
    let content = b"synthesis payload";
    fixture(remote.path(), content);
    let entry = media("Core", &format!("file://{}", remote.path().display()));
    let downloader = FileDownloader;

    let report = update_media(
        &entry,
        cache.path(),
        &downloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap();
    assert_eq!(report.updated, ["synthesis.hdlist.cz"]);
    assert!(report.up_to_date.is_empty());
    assert_eq!(
        fs::read(cache.path().join("synthesis.hdlist.cz")).unwrap(),
        content
    );

    let report = update_media(
        &entry,
        cache.path(),
        &downloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap();
    assert!(report.updated.is_empty());
    assert_eq!(report.up_to_date, ["synthesis.hdlist.cz"]);
}

#[test]
fn downloads_when_remote_metadata_changes() {
    let remote = TempDir::new("changed");
    let cache = TempDir::new("changed-cache");
    let entry = media("Core", &format!("file://{}", remote.path().display()));
    let downloader = FileDownloader;
    fixture(remote.path(), b"first");

    update_media(
        &entry,
        cache.path(),
        &downloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap();

    fixture(remote.path(), b"second");
    let report = update_media(
        &entry,
        cache.path(),
        &downloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap();
    assert_eq!(report.updated, ["synthesis.hdlist.cz"]);
    assert_eq!(
        fs::read(cache.path().join("synthesis.hdlist.cz")).unwrap(),
        b"second"
    );
}

#[test]
fn checksum_mismatch_is_reported() {
    let remote = TempDir::new("bad-checksum");
    let cache = TempDir::new("bad-checksum-cache");
    let media_info = remote.path().join("media_info");
    fs::create_dir_all(&media_info).unwrap();
    fs::write(media_info.join("synthesis.hdlist.cz"), b"payload").unwrap();
    fs::write(
        media_info.join("MD5SUM"),
        "00000000000000000000000000000000  synthesis.hdlist.cz\n",
    )
    .unwrap();
    let entry = media("Bad", &format!("file://{}", remote.path().display()));

    let err = update_media(
        &entry,
        cache.path(),
        &FileDownloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap_err();
    assert!(err.to_string().contains("checksum"));
}

#[test]
fn update_all_continues_after_failure() {
    let remote = TempDir::new("multi");
    let cache = TempDir::new("multi-cache");
    fixture(remote.path(), b"payload");

    let good = media("Good", &format!("file://{}", remote.path().display()));
    let bad = media(
        "Bad",
        &format!("file://{}", cache.path().join("missing").display()),
    );

    let reports = update_all(
        &[bad, good],
        cache.path(),
        &FileDownloader,
        &policy(),
        &mut NullProgress,
    );
    assert_eq!(reports.len(), 2);
    assert!(!reports[0].errors.is_empty());
    assert_eq!(reports[1].updated, ["synthesis.hdlist.cz"]);
}

#[test]
fn local_media_is_copied_from_directory() {
    let remote = TempDir::new("local");
    let cache = TempDir::new("local-cache");
    let content = b"local synthesis";
    fixture(remote.path(), content);
    let mut entry = media("Local", &format!("file://{}", remote.path().display()));
    entry.kind = MediaKind::Local;

    let report = update_media(
        &entry,
        cache.path(),
        &FileDownloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap();
    assert_eq!(report.updated, ["synthesis.hdlist.cz"]);
    assert_eq!(
        fs::read(cache.path().join("synthesis.hdlist.cz")).unwrap(),
        content
    );
}

#[test]
fn downloads_rpm_into_cache() {
    let remote = TempDir::new("rpm-remote");
    let cache = TempDir::new("rpm-cache");
    fs::write(remote.path().join("nano-7.2-1.x86_64.rpm"), b"rpm payload").unwrap();
    let entry = media("Example", &format!("file://{}", remote.path().display()));

    let path = fetch_package(
        &entry,
        "nano-7.2-1.x86_64.rpm",
        cache.path(),
        &FileDownloader,
        &policy(),
        &mut NullProgress,
    )
    .unwrap();

    assert_eq!(fs::read(&path).unwrap(), b"rpm payload");
    assert!(path.ends_with("Example/nano-7.2-1.x86_64.rpm"));
}

#[test]
fn local_dir_for_is_stable() {
    assert_eq!(
        local_dir_for(Path::new("/cache"), "Core"),
        Path::new("/cache/Core")
    );
}
