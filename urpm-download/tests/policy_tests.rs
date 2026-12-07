use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use urpm_api::{
    DigestAlgorithm, Downloader, FetchOutcome, FetchRequest, ProgressSink, TransportCapabilities,
    UrpmError,
};
use urpm_download::{digest_bytes, expected_digest, DownloadPolicy};

struct MockDownloader {
    data: Vec<u8>,
    failures: AtomicU32,
    calls: AtomicUsize,
}

impl MockDownloader {
    fn new(data: &[u8]) -> Self {
        Self {
            data: data.to_vec(),
            failures: AtomicU32::new(0),
            calls: AtomicUsize::new(0),
        }
    }

    fn fail_times(&self, count: u32) {
        self.failures.store(count, Ordering::Relaxed);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

impl Downloader for MockDownloader {
    fn fetch(
        &self,
        req: &FetchRequest,
        _progress: &mut dyn ProgressSink,
    ) -> Result<FetchOutcome, UrpmError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.failures.load(Ordering::Relaxed) > 0 {
            self.failures.fetch_sub(1, Ordering::Relaxed);
            return Err(UrpmError::Download {
                url: req.url.clone(),
                message: "transient failure".to_string(),
            });
        }

        let start = req.resume_from as usize;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&req.destination)
            .map_err(UrpmError::from)?;
        file.write_all(&self.data[start..])
            .map_err(UrpmError::from)?;

        Ok(FetchOutcome {
            bytes: (self.data.len() - start) as u64,
            resumed: start > 0,
            final_url: req.url.clone(),
        })
    }

    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities {
            resume: true,
            range: true,
            proxy: false,
            tls: false,
            ftp: false,
        }
    }
}

struct NullProgress;
impl ProgressSink for NullProgress {
    fn start(&mut self, _label: &str, _total: Option<u64>) {}
    fn advance(&mut self, _bytes: u64) {}
    fn finish(&mut self) {}
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "urpm-download-{tag}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn policy() -> DownloadPolicy {
    DownloadPolicy {
        retries: 2,
        retry_delay: Duration::ZERO,
        resume: true,
        verify: true,
        atomic: true,
    }
}

fn request(dir: &std::path::Path, data: &[u8]) -> FetchRequest {
    FetchRequest {
        url: "mock://payload".to_string(),
        destination: dir.join("payload.bin"),
        resume_from: 0,
        expected_size: Some(data.len() as u64),
        expected_digest: Some(expected_digest(
            DigestAlgorithm::Sha256,
            digest_bytes(data, DigestAlgorithm::Sha256),
        )),
        timeout: None,
        headers: Vec::new(),
    }
}

#[test]
fn downloads_and_verifies_digest() {
    let dir = TempDir::new("ok");
    let data = b"download payload";
    let transport = MockDownloader::new(data);
    let outcome = policy()
        .download(&request(dir.path(), data), &transport, &mut NullProgress)
        .unwrap();

    assert!(!outcome.skipped);
    assert_eq!(outcome.attempts, 1);
    assert_eq!(fs::read(dir.path().join("payload.bin")).unwrap(), data);
    assert!(!dir.path().join("payload.bin.part").exists());
}

#[test]
fn retries_transient_failure() {
    let dir = TempDir::new("retry");
    let data = b"retry payload";
    let transport = MockDownloader::new(data);
    transport.fail_times(1);

    let outcome = policy()
        .download(&request(dir.path(), data), &transport, &mut NullProgress)
        .unwrap();
    assert_eq!(outcome.attempts, 2);
    assert_eq!(transport.calls(), 2);
    assert_eq!(fs::read(dir.path().join("payload.bin")).unwrap(), data);
}

#[test]
fn resumes_partial_download() {
    let dir = TempDir::new("resume");
    let data = b"0123456789abcdef";
    fs::write(dir.path().join("payload.bin.part"), &data[..6]).unwrap();
    let transport = MockDownloader::new(data);

    let outcome = policy()
        .download(&request(dir.path(), data), &transport, &mut NullProgress)
        .unwrap();
    assert!(outcome.resumed);
    assert_eq!(fs::read(dir.path().join("payload.bin")).unwrap(), data);
}

#[test]
fn skips_existing_verified_file() {
    let dir = TempDir::new("skip");
    let data = b"already here";
    fs::write(dir.path().join("payload.bin"), data).unwrap();
    let transport = MockDownloader::new(b"different");

    let outcome = policy()
        .download(&request(dir.path(), data), &transport, &mut NullProgress)
        .unwrap();
    assert!(outcome.skipped);
    assert_eq!(transport.calls(), 0);
    assert_eq!(fs::read(dir.path().join("payload.bin")).unwrap(), data);
}

#[test]
fn checksum_mismatch_fails_without_final_file() {
    let dir = TempDir::new("checksum");
    let data = b"expected payload";
    let mut req = request(dir.path(), data);
    req.expected_digest = Some(expected_digest(
        DigestAlgorithm::Sha256,
        digest_bytes(b"wrong", DigestAlgorithm::Sha256),
    ));
    let transport = MockDownloader::new(data);

    assert!(policy()
        .download(&req, &transport, &mut NullProgress)
        .is_err());
    assert!(!dir.path().join("payload.bin").exists());
    assert!(!dir.path().join("payload.bin.part").exists());
}
