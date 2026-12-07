//! Reading urpmi XML file lists (`files.xml`, usually `files.xml.lzma`).
//!
//! The format is line oriented inside XML text nodes:
//!
//! ```xml
//! <media_info>
//!   <files fn="bash-5.2-1.x86_64">
//! /usr/bin/bash
//! /usr/bin/bashbug
//!   </files>
//! </media_info>
//! ```
//!
//! This is what `urpmf` searches; it is not the rpm-md `<filelists>` schema.
//! Real repositories may contain unescaped bytes in file names, so the parser
//! follows the reference fast path and scans lines instead of requiring a
//! strictly well-formed XML document.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use liblzma::read::XzDecoder;
use liblzma::stream::Stream;

use crate::synthesis::split_fullname;

/// Calls `sink(package_name, file_path)` for every file in a file list.
pub fn scan_filelist(path: &Path, sink: &mut dyn FnMut(&str, &str)) -> Result<()> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let reader = decompressed_reader(file).with_context(|| format!("read {}", path.display()))?;
    let lines = BufReader::new(reader).split(b'\n');

    let mut package: Option<String> = None;
    for line in lines {
        let line = line.with_context(|| format!("read {}", path.display()))?;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches('\r');

        if line.starts_with('<') {
            // A new tag resets the current package unless it declares `fn`,
            // matching the reference fast-path scanner.
            package = tag_package_name(line);
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if let Some(name) = package.as_deref() {
            sink(name, line);
        }
    }

    Ok(())
}

/// Extracts the package name from a `<files fn="..." ...>` line.
///
/// This deliberately mirrors the reference fast-path scanner: `fn` is read
/// with double quotes, while `disttag`/`distepoch` are only recognized with
/// single quotes. Repositories that emit `disttag="R11"` therefore keep the
/// disttag in the parsed name (`bashtop-0.9.25`), exactly like `urpmf`.
fn tag_package_name(line: &str) -> Option<String> {
    let fullname = attribute(line, "fn", '"')?;
    let disttag = attribute(line, "disttag", '\'');
    let distepoch = attribute(line, "distepoch", '\'');
    let name = split_fullname(fullname, disttag, distepoch)
        .map(|(name, _, _, _)| name)
        .unwrap_or_else(|_| fullname.to_string());
    Some(name)
}

/// Reads `name="value"` or `name='value'` from a tag line.
fn attribute<'a>(line: &'a str, name: &str, quote: char) -> Option<&'a str> {
    let pattern = format!("{name}={quote}");
    let start = line.find(&pattern)?;
    let rest = &line[start + pattern.len()..];
    let end = rest.find(quote)?;
    Some(&rest[..end])
}

fn decompressed_reader(file: File) -> Result<Box<dyn Read>> {
    let mut file = BufReader::new(file);
    let magic = {
        let buffer = file.fill_buf()?;
        buffer[..buffer.len().min(6)].to_vec()
    };
    if magic.starts_with(&[0x1f, 0x8b]) {
        Ok(Box::new(GzDecoder::new(file)))
    } else if is_plain_text(&magic) {
        Ok(Box::new(file))
    } else {
        // Auto detection covers both `.xz` and legacy LZMA-alone streams,
        // matching `xz -dc` that the reference uses for `.lzma` files.
        let stream = Stream::new_auto_decoder(u64::MAX, 0)
            .map_err(|err| anyhow::anyhow!("cannot create LZMA decoder: {err}"))?;
        Ok(Box::new(XzDecoder::new_stream(file, stream)))
    }
}

fn is_plain_text(magic: &[u8]) -> bool {
    match magic.first() {
        None => true,
        Some(byte) => byte.is_ascii_whitespace() || *byte == b'<' || *byte == 0xef,
    }
}

/// Returns the file-list file for a media cache directory.
///
/// A medium has a single file list. Prefer the standard names in
/// `media_info/`; fall back to versioned names used by some mirrors
/// (`20260101-120000-files.xml.lzma`). This avoids scanning the same content
/// twice when a versioned symlink coexists with the standard name.
pub fn find_filelists(media_dir: &Path) -> Vec<PathBuf> {
    for dir in [media_dir.join("media_info"), media_dir.to_path_buf()] {
        for name in ["files.xml.lzma", "files.xml.gz", "files.xml"] {
            let path = dir.join(name);
            if path.is_file() {
                return vec![std::fs::canonicalize(&path).unwrap_or(path)];
            }
        }

        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut versioned = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.ends_with("-files.xml.lzma")
                || name.ends_with("-files.xml.gz")
                || name.ends_with("-files.xml")
            {
                versioned.push(path);
            }
        }
        versioned.sort();
        if let Some(path) = versioned.into_iter().find(|path| path.is_file()) {
            return vec![std::fs::canonicalize(&path).unwrap_or(path)];
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn sample() -> &'static str {
        "<?xml version=\"1.0\"?>\n<media_info>\n\
<files fn=\"bash-5.2-1.x86_64\">\n\
/usr/bin/bash\n\
/usr/bin/bashbug\n\
</files>\n\
<files fn=\"bashdb-1.0-1.noarch\" disttag='R11' distepoch='0'>\n\
/usr/bin/bashdb\n\
</files>\n\
</media_info>\n"
    }

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "urpm-hdlist-{name}-{}-{}.xml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut file = File::create(&path).unwrap();
        file.write_all(bytes).unwrap();
        path
    }

    #[test]
    fn scans_plain_xml() {
        let path = temp_file("plain", sample().as_bytes());
        let mut matches = Vec::new();
        scan_filelist(&path, &mut |package, file| {
            if file.contains("bash") {
                matches.push(format!("{package}:{file}"));
            }
        })
        .unwrap();
        let _ = std::fs::remove_file(path);

        assert_eq!(
            matches,
            [
                "bash:/usr/bin/bash",
                "bash:/usr/bin/bashbug",
                "bashdb:/usr/bin/bashdb"
            ]
        );
    }

    #[test]
    fn scans_xz_compressed_xml() {
        let mut encoder = liblzma::write::XzEncoder::new(Vec::new(), 6);
        encoder.write_all(sample().as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let path = temp_file("xz", &compressed);

        let mut names = Vec::new();
        scan_filelist(&path, &mut |package, _| names.push(package.to_string())).unwrap();
        let _ = std::fs::remove_file(path);

        assert_eq!(names, ["bash", "bash", "bashdb"]);
    }

    #[test]
    fn scans_legacy_lzma_stream() {
        let options = liblzma::stream::LzmaOptions::new_preset(6).unwrap();
        let stream = Stream::new_lzma_encoder(&options).unwrap();
        let mut encoder = liblzma::write::XzEncoder::new_stream(Vec::new(), stream);
        encoder.write_all(sample().as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let path = temp_file("lzma", &compressed);

        let mut names = Vec::new();
        scan_filelist(&path, &mut |package, _| names.push(package.to_string())).unwrap();
        let _ = std::fs::remove_file(path);

        assert_eq!(names, ["bash", "bash", "bashdb"]);
    }

    #[test]
    fn reproduces_reference_disttag_quote_quirk() {
        let input = "<media_info>\n\
<files fn=\"bashtop-0.9.25-1-R11.noarch\" disttag=\"R11\">\n\
/usr/bin/bashtop\n\
</files>\n\
<files fn=\"bashdb-1.0-1-R11.noarch\" disttag='R11'>\n\
/usr/bin/bashdb\n\
</files>\n\
</media_info>\n";
        let path = temp_file("disttag", input.as_bytes());
        let mut matches = Vec::new();
        scan_filelist(&path, &mut |package, file| {
            matches.push(format!("{package}:{file}"));
        })
        .unwrap();
        let _ = std::fs::remove_file(path);

        // Double-quoted disttag is ignored (reference fast path), so the
        // disttag stays in the name; single-quoted is stripped.
        assert_eq!(
            matches,
            ["bashtop-0.9.25:/usr/bin/bashtop", "bashdb:/usr/bin/bashdb"]
        );
    }

    #[test]
    fn tolerates_malformed_xml_in_file_names() {
        let input = "<media_info>\n<files fn=\"weird-1.0-1.x86_64\">\n\
/usr/share/a&b\n\
/usr/share/x<y\n\
</files>\n</media_info>\n";
        let path = temp_file("malformed", input.as_bytes());
        let mut files = Vec::new();
        scan_filelist(&path, &mut |_, file| files.push(file.to_string())).unwrap();
        let _ = std::fs::remove_file(path);

        assert_eq!(files, ["/usr/share/a&b", "/usr/share/x<y"]);
    }

    #[test]
    fn finds_standard_and_versioned_names_once() {
        let dir = std::env::temp_dir().join(format!(
            "urpm-hdlist-find-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let media = dir.join("media_info");
        std::fs::create_dir_all(&media).unwrap();
        let standard = media.join("files.xml.lzma");
        let mut file = File::create(&standard).unwrap();
        file.write_all(b"<media_info/>").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&standard, media.join("20260101-120000-files.xml.lzma"))
            .unwrap();
        File::create(media.join("info.xml.lzma")).unwrap();

        let found = find_filelists(&dir);
        let _ = std::fs::remove_dir_all(dir);

        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("files.xml.lzma"));
    }
}
