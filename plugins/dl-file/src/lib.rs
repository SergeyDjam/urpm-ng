//! Local-file transport.
//!
//! Accepts `file://` URLs and plain paths. Writes into
//! `FetchRequest::destination`, appending when `resume_from` is non-zero.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use urpm_api::{
    Downloader, FetchOutcome, FetchRequest, ProgressSink, Result, TransportCapabilities, UrpmError,
};

#[derive(Debug, Default, Clone, Copy)]
pub struct FileDownloader;

impl Downloader for FileDownloader {
    fn fetch(&self, req: &FetchRequest, progress: &mut dyn ProgressSink) -> Result<FetchOutcome> {
        let source = local_url_path(&req.url);
        let metadata = fs::metadata(&source).map_err(|err| download_error(req, err))?;
        if !metadata.is_file() {
            return Err(download_error_message(req, "source is not a regular file"));
        }

        let mut reader = File::open(&source).map_err(|err| download_error(req, err))?;
        let resumed = req.resume_from > 0;
        if resumed {
            reader
                .seek(SeekFrom::Start(req.resume_from))
                .map_err(|err| download_error(req, err))?;
        }

        let mut options = OpenOptions::new();
        options.write(true).create(true);
        if resumed {
            options.append(true);
        } else {
            options.truncate(true);
        }
        let mut output = options
            .open(&req.destination)
            .map_err(|err| download_error(req, err))?;

        progress.start(req.url.as_str(), Some(metadata.len()));
        let mut buffer = [0u8; 64 * 1024];
        let mut bytes = 0u64;
        loop {
            let count = reader
                .read(&mut buffer)
                .map_err(|err| download_error(req, err))?;
            if count == 0 {
                break;
            }
            output
                .write_all(&buffer[..count])
                .map_err(|err| download_error(req, err))?;
            bytes += count as u64;
            progress.advance(count as u64);
        }
        output.flush().map_err(|err| download_error(req, err))?;
        progress.finish();

        Ok(FetchOutcome {
            bytes,
            resumed,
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

fn local_url_path(url: &str) -> PathBuf {
    url.strip_prefix("file://")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(url))
}

fn download_error(req: &FetchRequest, err: std::io::Error) -> UrpmError {
    download_error_message(req, &err.to_string())
}

fn download_error_message(req: &FetchRequest, message: &str) -> UrpmError {
    UrpmError::Download {
        url: req.url.clone(),
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use urpm_api::ProgressSink;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("urpm-dl-file-{}-{unique}", std::process::id()));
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

    struct NullProgress;
    impl ProgressSink for NullProgress {
        fn start(&mut self, _label: &str, _total: Option<u64>) {}
        fn advance(&mut self, _bytes: u64) {}
        fn finish(&mut self) {}
    }

    #[test]
    fn copies_local_file() {
        let dir = TempDir::new();
        let source = dir.path().join("source");
        let destination = dir.path().join("nested/destination");
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(&source, b"hello").unwrap();

        let req = FetchRequest {
            url: format!("file://{}", source.display()),
            destination: destination.clone(),
            resume_from: 0,
            expected_size: Some(5),
            expected_digest: None,
            timeout: None,
            headers: Vec::new(),
        };
        let outcome = FileDownloader.fetch(&req, &mut NullProgress).unwrap();
        assert_eq!(outcome.bytes, 5);
        assert!(!outcome.resumed);
        assert_eq!(fs::read(&destination).unwrap(), b"hello");
    }

    #[test]
    fn resumes_partial_file() {
        let dir = TempDir::new();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        fs::write(&source, b"hello world").unwrap();
        fs::write(&destination, b"hello ").unwrap();

        let req = FetchRequest {
            url: format!("file://{}", source.display()),
            destination: destination.clone(),
            resume_from: 6,
            expected_size: Some(11),
            expected_digest: None,
            timeout: None,
            headers: Vec::new(),
        };
        let outcome = FileDownloader.fetch(&req, &mut NullProgress).unwrap();
        assert!(outcome.resumed);
        assert_eq!(fs::read(&destination).unwrap(), b"hello world");
    }

    #[test]
    fn reports_missing_source() {
        let dir = TempDir::new();
        let req = FetchRequest {
            url: format!("file://{}", dir.path().join("missing").display()),
            destination: dir.path().join("destination"),
            resume_from: 0,
            expected_size: None,
            expected_digest: None,
            timeout: None,
            headers: Vec::new(),
        };
        assert!(FileDownloader.fetch(&req, &mut NullProgress).is_err());
    }
}
