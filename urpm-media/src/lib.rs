//! Media metadata update policy.
//!
//! `update_media` downloads `media_info/MD5SUM`, compares local MD5 sums, and
//! fetches only changed metadata files. Errors are per media so one broken
//! repository does not stop the rest.

use std::fs;
use std::path::{Component, Path, PathBuf};

use urpm_api::{
    DigestAlgorithm, Downloader, FetchRequest, Media, MediaKind, ProgressSink, UrpmError,
};
use urpm_download::{digest_file, expected_digest, DownloadPolicy};

/// Result of updating one medium.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaUpdateReport {
    pub media: String,
    pub skipped: bool,
    pub updated: Vec<String>,
    pub up_to_date: Vec<String>,
    pub errors: Vec<String>,
}

impl MediaUpdateReport {
    pub fn is_failure(&self) -> bool {
        !self.errors.is_empty()
    }
}

/// Media update failure.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("cannot update medium '{media}': {source}")]
    Download {
        media: String,
        #[source]
        source: urpm_download::DownloadError,
    },

    #[error("invalid MD5SUM for medium '{media}': {message}")]
    InvalidChecksum { media: String, message: String },

    #[error("unsafe metadata path '{0}'")]
    UnsafePath(String),

    #[error("i/o error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl From<MediaError> for UrpmError {
    fn from(value: MediaError) -> Self {
        UrpmError::Media {
            media: "metadata".to_string(),
            message: value.to_string(),
        }
    }
}

/// Updates one medium into `local_dir`.
pub fn update_media(
    media: &Media,
    local_dir: &Path,
    downloader: &dyn Downloader,
    policy: &DownloadPolicy,
    progress: &mut dyn ProgressSink,
) -> Result<MediaUpdateReport, MediaError> {
    let mut report = MediaUpdateReport {
        media: media.name.clone(),
        ..MediaUpdateReport::default()
    };

    if !media.enabled || media.kind == MediaKind::Cdrom {
        report.skipped = true;
        return Ok(report);
    }

    fs::create_dir_all(local_dir).map_err(|source| MediaError::Io {
        path: local_dir.to_path_buf(),
        source,
    })?;

    let base = media_info_url(media);
    let checksum_path = local_dir.join("MD5SUM");
    download_metadata(
        &join_url(&base, "MD5SUM"),
        &checksum_path,
        None,
        media,
        downloader,
        policy,
        progress,
    )?;

    let checksum_text = fs::read_to_string(&checksum_path).map_err(|source| MediaError::Io {
        path: checksum_path.clone(),
        source,
    })?;
    let entries = parse_md5sum(&checksum_text).map_err(|message| MediaError::InvalidChecksum {
        media: media.name.clone(),
        message,
    })?;
    if entries.is_empty() {
        return Err(MediaError::InvalidChecksum {
            media: media.name.clone(),
            message: "no files listed".to_string(),
        });
    }

    for (md5, name) in entries {
        let relative = safe_relative(&name)?;
        let local_path = local_dir.join(&relative);

        if local_path.is_file() {
            let actual = digest_file(&local_path, DigestAlgorithm::Md5).map_err(|source| {
                MediaError::Download {
                    media: media.name.clone(),
                    source,
                }
            })?;
            if actual.eq_ignore_ascii_case(&md5) {
                report.up_to_date.push(name);
                continue;
            }
        }

        if let Some(parent) = local_path.parent() {
            fs::create_dir_all(parent).map_err(|source| MediaError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let url = join_url(&base, &name);
        download_metadata(
            &url,
            &local_path,
            Some(md5.clone()),
            media,
            downloader,
            policy,
            progress,
        )?;
        report.updated.push(name);
    }

    Ok(report)
}

/// Downloads one RPM into the media cache, if it is not there yet.
pub fn fetch_package(
    media: &Media,
    filename: &str,
    cache_root: &Path,
    downloader: &dyn Downloader,
    policy: &DownloadPolicy,
    progress: &mut dyn ProgressSink,
) -> Result<PathBuf, MediaError> {
    let dir = local_dir_for(cache_root, &media.name);
    fetch_package_into(media, filename, &dir, downloader, policy, progress)
}

/// Downloads one RPM into a specific directory, if it is not there yet.
pub fn fetch_package_into(
    media: &Media,
    filename: &str,
    directory: &Path,
    downloader: &dyn Downloader,
    policy: &DownloadPolicy,
    progress: &mut dyn ProgressSink,
) -> Result<PathBuf, MediaError> {
    fs::create_dir_all(directory).map_err(|source| MediaError::Io {
        path: directory.to_path_buf(),
        source,
    })?;

    let relative = safe_relative(filename)?;
    let destination = directory.join(relative);
    if destination.is_file() {
        return Ok(destination);
    }

    let request = FetchRequest {
        url: join_url(&media.url, filename),
        destination: destination.clone(),
        resume_from: 0,
        expected_size: None,
        expected_digest: None,
        timeout: None,
        headers: Vec::new(),
    };
    policy
        .download(&request, downloader, progress)
        .map_err(|source| MediaError::Download {
            media: media.name.clone(),
            source,
        })?;
    Ok(destination)
}

/// Updates every media entry; failures are recorded per entry.
pub fn update_all(
    media: &[Media],
    local_root: &Path,
    downloader: &dyn Downloader,
    policy: &DownloadPolicy,
    progress: &mut dyn ProgressSink,
) -> Vec<MediaUpdateReport> {
    media
        .iter()
        .map(|entry| {
            let local_dir = local_dir_for(local_root, &entry.name);
            match update_media(entry, &local_dir, downloader, policy, progress) {
                Ok(report) => report,
                Err(err) => MediaUpdateReport {
                    media: entry.name.clone(),
                    errors: vec![err.to_string()],
                    ..MediaUpdateReport::default()
                },
            }
        })
        .collect()
}

/// Resolves the cache directory for a medium.
pub fn local_dir_for(local_root: &Path, media_name: &str) -> PathBuf {
    let mut safe = String::with_capacity(media_name.len());
    for ch in media_name.chars() {
        if ch == '/' || ch == '\\' || ch == '\0' {
            safe.push('_');
        } else {
            safe.push(ch);
        }
    }
    if safe.is_empty() || safe == "." || safe == ".." {
        safe = "media".to_string();
    }
    local_root.join(safe)
}

/// Base URL of the `media_info` directory.
pub fn media_info_url(media: &Media) -> String {
    let dir = media.media_info_dir.as_deref().unwrap_or("media_info");
    join_url(&media.url, dir)
}

fn join_url(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    format!("{base}/{path}")
}

fn download_metadata(
    url: &str,
    destination: &Path,
    expected_md5: Option<String>,
    media: &Media,
    downloader: &dyn Downloader,
    policy: &DownloadPolicy,
    progress: &mut dyn ProgressSink,
) -> Result<(), MediaError> {
    let request = FetchRequest {
        url: url.to_string(),
        destination: destination.to_path_buf(),
        resume_from: 0,
        expected_size: None,
        expected_digest: expected_md5.map(|md5| expected_digest(DigestAlgorithm::Md5, md5)),
        timeout: None,
        headers: Vec::new(),
    };
    policy
        .download(&request, downloader, progress)
        .map(|_| ())
        .map_err(|source| MediaError::Download {
            media: media.name.clone(),
            source,
        })
}

fn safe_relative(name: &str) -> Result<PathBuf, MediaError> {
    let path = Path::new(name);
    let mut safe = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => safe.push(value),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(MediaError::UnsafePath(name.to_string()))
            }
        }
    }
    if safe.as_os_str().is_empty() {
        return Err(MediaError::UnsafePath(name.to_string()));
    }
    Ok(safe)
}

/// Parses `md5sum` output: `MD5  filename` or `MD5 *filename`.
pub fn parse_md5sum(input: &str) -> Result<Vec<(String, String)>, String> {
    let mut entries = Vec::new();
    for (index, raw) in input.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let md5 = parts.next().unwrap_or("").trim();
        let name = parts.next().unwrap_or("").trim().trim_start_matches('*');
        if md5.len() != 32 || !md5.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!("line {}: invalid MD5 value", index + 1));
        }
        if name.is_empty() {
            return Err(format!("line {}: missing filename", index + 1));
        }
        entries.push((md5.to_ascii_lowercase(), name.to_string()));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_md5sum() {
        let input = "900150983cd24fb0d6963f7d28e17f72  synthesis.hdlist.cz\n\
                     # comment\n\
                     900150983cd24fb0d6963f7d28e17f72 *media_info.xml\n";
        let entries = parse_md5sum(input).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].1, "synthesis.hdlist.cz");
        assert_eq!(entries[1].1, "media_info.xml");
    }

    #[test]
    fn rejects_malformed_md5sum() {
        assert!(parse_md5sum("not-a-md5  file\n").is_err());
        assert!(parse_md5sum("900150983cd24fb0d6963f7d28e17f72\n").is_err());
    }

    #[test]
    fn rejects_unsafe_paths() {
        assert!(safe_relative("../escape").is_err());
        assert!(safe_relative("/absolute").is_err());
        assert!(safe_relative("nested/file").is_ok());
    }

    #[test]
    fn local_dir_is_sanitized() {
        let dir = local_dir_for(Path::new("/tmp/cache"), "Core/../x");
        assert_eq!(dir, Path::new("/tmp/cache/Core_.._x"));
    }
}
