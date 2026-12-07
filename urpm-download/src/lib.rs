//! Download policy.
//!
//! The policy owns retries, resume, checksum verification, and atomic writes.
//! A transport plugin only moves bytes into the destination path.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use digest::Digest as _;
use digest::DynDigest;
use md5::Md5;
use sha1::Sha1;
use sha2::Sha256;

use urpm_api::{
    Digest, DigestAlgorithm, Downloader, FetchOutcome, FetchRequest, ProgressSink, Result,
    UrpmError,
};

/// Retry and integrity policy for downloads.
#[derive(Debug, Clone)]
pub struct DownloadPolicy {
    pub retries: u32,
    pub retry_delay: Duration,
    pub resume: bool,
    pub verify: bool,
    pub atomic: bool,
}

impl Default for DownloadPolicy {
    fn default() -> Self {
        Self {
            retries: 3,
            retry_delay: Duration::from_millis(200),
            resume: true,
            verify: true,
            atomic: true,
        }
    }
}

/// Result of a successful download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub path: PathBuf,
    pub bytes: u64,
    pub resumed: bool,
    pub skipped: bool,
    pub attempts: u32,
    pub final_url: String,
}

/// Download failure.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("download failed for {url}: {message}")]
    Transport { url: String, message: String },

    #[error("checksum mismatch for {path}: expected {expected}, got {actual}")]
    Checksum {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("size mismatch for {path}: expected {expected}, got {actual}")]
    Size {
        path: PathBuf,
        expected: u64,
        actual: u64,
    },

    #[error("i/o error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("unsupported digest algorithm")]
    UnsupportedDigest,
}

impl From<DownloadError> for UrpmError {
    fn from(value: DownloadError) -> Self {
        UrpmError::Download {
            url: String::new(),
            message: value.to_string(),
        }
    }
}

impl DownloadPolicy {
    /// Downloads one request, resuming and retrying according to the policy.
    pub fn download(
        &self,
        request: &FetchRequest,
        transport: &dyn Downloader,
        progress: &mut dyn ProgressSink,
    ) -> std::result::Result<DownloadOutcome, DownloadError> {
        if self.verify {
            if let Some(outcome) = self.skip_existing(request)? {
                return Ok(outcome);
            }
        }

        let destination = request.destination.clone();
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|source| DownloadError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let partial = if self.atomic {
            PathBuf::from(format!("{}.part", destination.display()))
        } else {
            destination.clone()
        };

        let capabilities = transport.capabilities();
        let can_resume = self.resume && capabilities.resume;
        let mut last_error = None;

        for attempt in 0..=self.retries {
            let resume_from = if can_resume {
                fs::metadata(&partial).map(|meta| meta.len()).unwrap_or(0)
            } else {
                0
            };
            if resume_from == 0 && partial.exists() {
                let _ = fs::remove_file(&partial);
            }

            let mut attempt_request = request.clone();
            attempt_request.destination = partial.clone();
            attempt_request.resume_from = resume_from;

            progress.start(
                request.url.as_str(),
                request.expected_size.or(Some(resume_from)),
            );

            match transport.fetch(&attempt_request, progress) {
                Ok(outcome) => {
                    if let Err(err) = self.validate(&partial, request) {
                        progress.finish();
                        let _ = fs::remove_file(&partial);
                        last_error = Some(err);
                        if attempt < self.retries {
                            self.sleep();
                        }
                        continue;
                    }

                    if self.atomic {
                        if destination.exists() {
                            fs::remove_file(&destination).map_err(|source| DownloadError::Io {
                                path: destination.clone(),
                                source,
                            })?;
                        }
                        fs::rename(&partial, &destination).map_err(|source| DownloadError::Io {
                            path: destination.clone(),
                            source,
                        })?;
                    }

                    let bytes = fs::metadata(&destination)
                        .map(|meta| meta.len())
                        .unwrap_or(outcome.bytes);
                    progress.finish();
                    return Ok(DownloadOutcome {
                        path: destination,
                        bytes,
                        resumed: resume_from > 0,
                        skipped: false,
                        attempts: attempt + 1,
                        final_url: outcome.final_url,
                    });
                }
                Err(err) => {
                    progress.finish();
                    last_error = Some(DownloadError::Transport {
                        url: request.url.clone(),
                        message: err.to_string(),
                    });
                    if attempt < self.retries {
                        self.sleep();
                    }
                }
            }
        }

        Err(last_error.unwrap_or_else(|| DownloadError::Transport {
            url: request.url.clone(),
            message: "download failed without a diagnostic".to_string(),
        }))
    }

    /// Downloads a batch sequentially, preserving input order.
    pub fn download_many(
        &self,
        requests: &[FetchRequest],
        transport: &dyn Downloader,
        progress: &mut dyn ProgressSink,
    ) -> Vec<std::result::Result<DownloadOutcome, DownloadError>> {
        requests
            .iter()
            .map(|request| self.download(request, transport, progress))
            .collect()
    }

    fn skip_existing(
        &self,
        request: &FetchRequest,
    ) -> std::result::Result<Option<DownloadOutcome>, DownloadError> {
        if request.expected_size.is_none() && request.expected_digest.is_none() {
            return Ok(None);
        }

        let metadata = match fs::metadata(&request.destination) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(DownloadError::Io {
                    path: request.destination.clone(),
                    source,
                })
            }
        };

        if let Some(expected) = request.expected_size {
            if metadata.len() != expected {
                return Ok(None);
            }
        }

        if let Some(digest) = &request.expected_digest {
            let actual = digest_file(&request.destination, digest.algorithm)?;
            if !actual.eq_ignore_ascii_case(&digest.hex) {
                return Ok(None);
            }
        }

        Ok(Some(DownloadOutcome {
            path: request.destination.clone(),
            bytes: metadata.len(),
            resumed: false,
            skipped: true,
            attempts: 0,
            final_url: request.url.clone(),
        }))
    }

    fn validate(
        &self,
        path: &Path,
        request: &FetchRequest,
    ) -> std::result::Result<(), DownloadError> {
        if !self.verify {
            return Ok(());
        }

        let metadata = fs::metadata(path).map_err(|source| DownloadError::Io {
            path: path.to_path_buf(),
            source,
        })?;

        if let Some(expected) = request.expected_size {
            if metadata.len() != expected {
                return Err(DownloadError::Size {
                    path: path.to_path_buf(),
                    expected,
                    actual: metadata.len(),
                });
            }
        }

        if let Some(digest) = &request.expected_digest {
            let actual = digest_file(path, digest.algorithm)?;
            if !actual.eq_ignore_ascii_case(&digest.hex) {
                return Err(DownloadError::Checksum {
                    path: path.to_path_buf(),
                    expected: digest.hex.clone(),
                    actual,
                });
            }
        }

        Ok(())
    }

    fn sleep(&self) {
        if !self.retry_delay.is_zero() {
            std::thread::sleep(self.retry_delay);
        }
    }
}

/// Computes a digest of a file.
pub fn digest_file(
    path: &Path,
    algorithm: DigestAlgorithm,
) -> std::result::Result<String, DownloadError> {
    let mut file = File::open(path).map_err(|source| DownloadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buffer = [0u8; 64 * 1024];
    let mut hasher = hasher(algorithm)?;

    loop {
        let count = file.read(&mut buffer).map_err(|source| DownloadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }

    Ok(hex(&hasher.finalize()))
}

/// Computes a digest of an in-memory buffer.
pub fn digest_bytes(bytes: &[u8], algorithm: DigestAlgorithm) -> String {
    let mut hasher = hasher(algorithm).expect("supported digest");
    hasher.update(bytes);
    hex(&hasher.finalize())
}

fn hasher(algorithm: DigestAlgorithm) -> std::result::Result<Box<dyn DynDigest>, DownloadError> {
    match algorithm {
        DigestAlgorithm::Md5 => Ok(Box::new(Md5::new())),
        DigestAlgorithm::Sha1 => Ok(Box::new(Sha1::new())),
        DigestAlgorithm::Sha256 => Ok(Box::new(Sha256::new())),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Copies a local file into the requested destination, supporting resume.
pub fn copy_file(
    source: &Path,
    request: &FetchRequest,
    progress: &mut dyn ProgressSink,
) -> Result<FetchOutcome> {
    let metadata = fs::metadata(source).map_err(|err| UrpmError::Download {
        url: request.url.clone(),
        message: err.to_string(),
    })?;
    if !metadata.is_file() {
        return Err(UrpmError::Download {
            url: request.url.clone(),
            message: "source is not a regular file".to_string(),
        });
    }

    let mut reader = File::open(source).map_err(|err| UrpmError::Download {
        url: request.url.clone(),
        message: err.to_string(),
    })?;

    let resumed = request.resume_from > 0;
    if resumed {
        std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(request.resume_from)).map_err(
            |err| UrpmError::Download {
                url: request.url.clone(),
                message: err.to_string(),
            },
        )?;
    }

    let mut options = OpenOptions::new();
    options.write(true).create(true);
    if resumed {
        options.append(true);
    } else {
        options.truncate(true);
    }
    let mut output = options
        .open(&request.destination)
        .map_err(|err| UrpmError::Download {
            url: request.url.clone(),
            message: err.to_string(),
        })?;

    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let count = reader
            .read(&mut buffer)
            .map_err(|err| UrpmError::Download {
                url: request.url.clone(),
                message: err.to_string(),
            })?;
        if count == 0 {
            break;
        }
        output
            .write_all(&buffer[..count])
            .map_err(|err| UrpmError::Download {
                url: request.url.clone(),
                message: err.to_string(),
            })?;
        total += count as u64;
        progress.advance(count as u64);
    }
    output.flush().map_err(|err| UrpmError::Download {
        url: request.url.clone(),
        message: err.to_string(),
    })?;

    Ok(FetchOutcome {
        bytes: total,
        resumed,
        final_url: request.url.clone(),
    })
}

/// Extracts a local path from a `file://` or plain path URL.
pub fn local_url_path(url: &str) -> PathBuf {
    url.strip_prefix("file://")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(url))
}

/// Digest helper used by transports and media code.
pub fn expected_digest(algorithm: DigestAlgorithm, hex: impl Into<String>) -> Digest {
    Digest {
        algorithm,
        hex: hex.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_matches_known_values() {
        assert_eq!(
            digest_bytes(b"abc", DigestAlgorithm::Sha256),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest_bytes(b"abc", DigestAlgorithm::Md5),
            "900150983cd24fb0d6963f7d28e17f72"
        );
    }

    #[test]
    fn local_url_is_stripped() {
        assert_eq!(local_url_path("file:///tmp/a"), PathBuf::from("/tmp/a"));
        assert_eq!(local_url_path("/tmp/a"), PathBuf::from("/tmp/a"));
    }
}
