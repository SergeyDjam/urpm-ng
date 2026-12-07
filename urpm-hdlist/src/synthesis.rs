//! Synthesis reader and writer.
//!
//! The format is line based: each block starts with `@section@...` and ends
//! with `@info@fullname@epoch@size@group[@disttag[@distepoch]]`. Dependency
//! sections store entries joined by `@`, in the same form produced by
//! `URPM::Package::Pkg_build_info()`.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use flate2::read::GzDecoder;
use urpm_api::Evr;
use urpm_rpm_header::RpmInfo;

/// Package entry parsed from a synthesis list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SynthesisPackage {
    pub name: String,
    pub version: String,
    pub release: String,
    pub arch: String,
    pub epoch: u32,
    pub size: u64,
    pub group: String,
    pub disttag: Option<String>,
    pub distepoch: Option<String>,
    pub summary: String,
    pub provides: Vec<String>,
    pub requires: Vec<String>,
    pub conflicts: Vec<String>,
    pub obsoletes: Vec<String>,
    pub suggests: Vec<String>,
}

impl SynthesisPackage {
    pub fn fullname(&self) -> String {
        format!(
            "{}-{}-{}.{}",
            self.name, self.version, self.release, self.arch
        )
    }
}

/// Reads one synthesis file. Both plain text and gzip-compressed data are
/// accepted.
pub fn read_synthesis(path: &Path) -> Result<Vec<SynthesisPackage>> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    read_synthesis_bytes(&bytes).with_context(|| format!("parse {}", path.display()))
}

/// Parses synthesis data from memory, decompressing gzip when detected.
pub fn read_synthesis_bytes(bytes: &[u8]) -> Result<Vec<SynthesisPackage>> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoder = GzDecoder::new(bytes);
        let mut plain = String::new();
        decoder.read_to_string(&mut plain)?;
        parse_synthesis(&plain)
    } else {
        parse_synthesis(&String::from_utf8_lossy(bytes))
    }
}

/// Reads every `synthesis.hdlist*` file in a directory in deterministic order.
pub fn read_synthesis_dir(dir: &Path) -> Result<Vec<SynthesisPackage>> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("read directory {}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.starts_with("synthesis.hdlist"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();

    let mut packages = Vec::new();
    for file in files {
        packages.extend(read_synthesis(&file)?);
    }
    Ok(packages)
}

/// Parses synthesis text.
pub fn parse_synthesis(input: &str) -> Result<Vec<SynthesisPackage>> {
    let mut packages = Vec::new();
    let mut pending = SynthesisPackage::default();
    let mut has_sections = false;

    for (index, raw) in input.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }

        let Some(rest) = line.strip_prefix('@') else {
            return Err(anyhow!("bad synthesis line {line_no}: {line:?}"));
        };
        let Some((tag, data)) = rest.split_once('@') else {
            return Err(anyhow!("bad synthesis line {line_no}: {line:?}"));
        };

        match tag {
            "info" => {
                let package = parse_info(data, &pending)
                    .with_context(|| format!("bad @info@ at line {line_no}"))?;
                packages.push(package);
                pending = SynthesisPackage::default();
                has_sections = false;
            }
            "filesize" => {
                pending.size = data
                    .trim()
                    .parse::<u64>()
                    .with_context(|| format!("bad @filesize@ at line {line_no}"))?;
                has_sections = true;
            }
            "summary" => {
                pending.summary = data.to_string();
                has_sections = true;
            }
            "provides" => {
                pending.provides = split_entries(data);
                has_sections = true;
            }
            "requires" => {
                pending.requires = split_entries(data);
                has_sections = true;
            }
            "conflicts" => {
                pending.conflicts = split_entries(data);
                has_sections = true;
            }
            "obsoletes" => {
                pending.obsoletes = split_entries(data);
                has_sections = true;
            }
            "suggests" => {
                pending.suggests = split_entries(data);
                has_sections = true;
            }
            _ => {
                // Unknown sections are ignored for forward compatibility.
            }
        }
    }

    if has_sections {
        return Err(anyhow!("synthesis ended before an @info@ line"));
    }

    Ok(packages)
}

fn parse_info(data: &str, pending: &SynthesisPackage) -> Result<SynthesisPackage> {
    let fields: Vec<&str> = data.split('@').collect();
    if fields.len() < 4 {
        return Err(anyhow!("expected fullname@epoch@size@group"));
    }

    let mut disttag = optional(fields.get(4).copied());
    let mut distepoch = optional(fields.get(5).copied());
    let (split_name, split_version, split_release, arch) =
        split_fullname(fields[0], disttag.as_deref(), distepoch.as_deref())?;
    // The `@info@` fullname is authoritative when the disttag/distepoch
    // fields are present. The self-provide is only a fallback for old
    // synthesis files that omit those fields (there the disttag otherwise
    // ends up inside the release).
    let (name, version, mut release) = if disttag.is_none() && distepoch.is_none() {
        match self_provide(&pending.provides, fields[0]) {
            Some((name, evr)) => (name, evr.version, evr.release),
            None => (split_name, split_version, split_release),
        }
    } else {
        (split_name, split_version, split_release)
    };
    if let Some((release_part, epoch_part)) = release.split_once(':') {
        let release_part = release_part.to_string();
        let epoch_part = epoch_part.to_string();
        release = release_part;
        if distepoch.is_none() {
            distepoch = Some(epoch_part);
        }
    }

    if disttag.is_none() {
        let without_arch = fields[0]
            .rsplit_once('.')
            .map(|(rest, _)| rest)
            .unwrap_or(fields[0]);
        let base = format!("{name}-{version}-{release}");
        if let Some(extra) = without_arch.strip_prefix(&base) {
            let extra = extra.trim_start_matches('-').trim_start_matches('.').trim();
            if !extra.is_empty() {
                disttag = Some(extra.to_string());
            }
        }
    }
    let epoch = fields[1]
        .trim()
        .parse::<u32>()
        .with_context(|| format!("invalid epoch {:?}", fields[1]))?;
    let size = fields[2]
        .trim()
        .parse::<u64>()
        .with_context(|| format!("invalid size {:?}", fields[2]))?;

    Ok(SynthesisPackage {
        name,
        version,
        release,
        arch,
        epoch,
        size,
        group: fields[3].to_string(),
        disttag,
        distepoch: distepoch.clone(),
        summary: pending.summary.clone(),
        provides: pending.provides.clone(),
        requires: pending.requires.clone(),
        conflicts: pending.conflicts.clone(),
        obsoletes: pending.obsoletes.clone(),
        suggests: pending.suggests.clone(),
    })
}

fn self_provide(provides: &[String], fullname: &str) -> Option<(String, Evr)> {
    let mut best: Option<(String, Evr)> = None;
    for entry in provides {
        let Some(open) = entry.rfind('[') else {
            continue;
        };
        if !entry.ends_with(']') {
            continue;
        }
        let name = entry[..open].trim();
        let inner = entry[open + 1..entry.len() - 1].trim();
        let mut parts = inner.split_whitespace();
        let Some(operator) = parts.next() else {
            continue;
        };
        if operator != "==" && operator != "=" {
            continue;
        }
        let Some(evr) = parts.next().and_then(Evr::parse) else {
            continue;
        };
        if !fullname.starts_with(&format!("{name}-")) {
            continue;
        }
        if best
            .as_ref()
            .map(|(current, _)| name.len() > current.len())
            .unwrap_or(true)
        {
            best = Some((name.to_string(), evr));
        }
    }
    best
}

pub(crate) fn split_fullname(
    fullname: &str,
    disttag: Option<&str>,
    distepoch: Option<&str>,
) -> Result<(String, String, String, String)> {
    let (rest, arch) = fullname
        .rsplit_once('.')
        .ok_or_else(|| anyhow!("fullname has no architecture: {fullname:?}"))?;

    let mut rest = rest.to_string();
    let mut suffix_value = disttag
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .unwrap_or("")
        .to_string();
    if let Some(epoch) = distepoch.map(str::trim).filter(|value| !value.is_empty()) {
        suffix_value.push_str(epoch);
    }
    if !suffix_value.is_empty() {
        for separator in ['-', '.'] {
            let suffix = format!("{separator}{suffix_value}");
            if let Some(stripped) = rest.strip_suffix(&suffix) {
                rest = stripped.to_string();
                break;
            }
        }
    }

    let (name_version, release) = rest
        .rsplit_once('-')
        .ok_or_else(|| anyhow!("fullname has no release: {fullname:?}"))?;
    let (name, version) = name_version
        .rsplit_once('-')
        .ok_or_else(|| anyhow!("fullname has no version: {fullname:?}"))?;
    Ok((
        name.to_string(),
        version.to_string(),
        release.to_string(),
        arch.to_string(),
    ))
}

fn split_entries(data: &str) -> Vec<String> {
    data.split('@')
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

fn optional(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn write_list<W: Write>(writer: &mut W, name: &str, values: &[String]) -> std::io::Result<()> {
    if values.is_empty() {
        return Ok(());
    }
    writeln!(writer, "@{}@{}", name, values.join("@"))
}

/// Writes a synthesis list in the exact field order of `Pkg_build_info()`.
pub fn write_synthesis<W: Write>(
    writer: &mut W,
    packages: &[RpmInfo],
    _file_deps: Option<&HashSet<String>>,
) -> Result<()> {
    for pkg in packages {
        write_list(writer, "provides", &pkg.provides)?;
        write_list(writer, "conflicts", &pkg.conflicts)?;
        write_list(writer, "obsoletes", &pkg.obsoletes)?;
        write_list(writer, "requires", &pkg.requires)?;

        if !pkg.summary.is_empty() {
            writeln!(writer, "@summary@{}", pkg.summary)?;
        }
        if pkg.size != 0 {
            writeln!(writer, "@filesize@{}", pkg.size)?;
        }

        let epoch = pkg.epoch.unwrap_or(0);
        writeln!(
            writer,
            "@info@{}@{}@{}@{}",
            pkg.fullname(),
            epoch,
            pkg.size,
            pkg.group
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = concat!(
        "@provides@zstd[== 1.5.6-1]\n",
        "@requires@libc[>= 2.0]@libz[>= 1.0]\n",
        "@summary@Fast compression\n",
        "@filesize@12345\n",
        "@info@zstd-1.5.6-1.x86_64@0@12345@Archiving/Compression\n",
        "@requires@glibc[>= 2.0]\n",
        "@info@nano-7.2-1.x86_64@1@456@Editors@rosa2016.1@1\n",
    );

    #[test]
    fn parses_fields_and_dependencies() {
        let packages = parse_synthesis(SAMPLE).unwrap();
        assert_eq!(packages.len(), 2);

        let zstd = &packages[0];
        assert_eq!(zstd.name, "zstd");
        assert_eq!(zstd.version, "1.5.6");
        assert_eq!(zstd.release, "1");
        assert_eq!(zstd.arch, "x86_64");
        assert_eq!(zstd.epoch, 0);
        assert_eq!(zstd.size, 12345);
        assert_eq!(zstd.group, "Archiving/Compression");
        assert_eq!(zstd.summary, "Fast compression");
        assert_eq!(zstd.provides, ["zstd[== 1.5.6-1]"]);
        assert_eq!(zstd.requires, ["libc[>= 2.0]", "libz[>= 1.0]"]);
        assert_eq!(zstd.fullname(), "zstd-1.5.6-1.x86_64");

        let nano = &packages[1];
        assert_eq!(nano.epoch, 1);
        assert_eq!(nano.disttag.as_deref(), Some("rosa2016.1"));
        assert_eq!(nano.distepoch.as_deref(), Some("1"));
        assert_eq!(nano.requires, ["glibc[>= 2.0]"]);
    }

    #[test]
    fn strips_disttag_before_splitting_fullname() {
        let input = "@info@zstd-1.4.3-1-rosa2016.1.x86_64@0@12345@Archiving@rosa2016.1@\n";
        let packages = parse_synthesis(input).unwrap();
        let package = &packages[0];
        assert_eq!(package.name, "zstd");
        assert_eq!(package.version, "1.4.3");
        assert_eq!(package.release, "1");
        assert_eq!(package.arch, "x86_64");
        assert_eq!(package.disttag.as_deref(), Some("rosa2016.1"));
    }

    #[test]
    fn recovers_name_from_self_provide_without_disttag_field() {
        let input = concat!(
            "@provides@zstd[== 1.4.3-1]\n",
            "@info@zstd-1.4.3-1-rosa2016.1.x86_64@0@12345@Archiving/Compression\n",
        );
        let packages = parse_synthesis(input).unwrap();
        let package = &packages[0];
        assert_eq!(package.name, "zstd");
        assert_eq!(package.version, "1.4.3");
        assert_eq!(package.release, "1");
        assert_eq!(package.arch, "x86_64");
        assert_eq!(package.disttag.as_deref(), Some("rosa2016.1"));
    }

    #[test]
    fn info_fullname_wins_over_short_self_provide() {
        let input = concat!(
            "@provides@lib64stdc++-devel[== 5.5.0-3]\n",
            "@info@lib64stdc++-devel-5.5.0_2017.10-3-rosa2016.1.x86_64@0@12345@Development@rosa@2016.1\n",
        );
        let packages = parse_synthesis(input).unwrap();
        let package = &packages[0];
        assert_eq!(package.name, "lib64stdc++-devel");
        assert_eq!(package.version, "5.5.0_2017.10");
        assert_eq!(package.release, "3");
        assert_eq!(package.arch, "x86_64");
    }

    #[test]
    fn moves_colon_distepoch_out_of_release() {
        let input = "@info@glibc-2.24-11:2016.1.x86_64@6@12345@Base\n";
        let packages = parse_synthesis(input).unwrap();
        let package = &packages[0];
        assert_eq!(package.name, "glibc");
        assert_eq!(package.version, "2.24");
        assert_eq!(package.release, "11");
        assert_eq!(package.distepoch.as_deref(), Some("2016.1"));
    }

    #[test]
    fn parses_disttag_and_distepoch() {
        let input = concat!(
            "@provides@zstd[== 1.4.3-1:2016.1]\n",
            "@info@zstd-1.4.3-1-rosa2016.1.x86_64@0@12345@Archiving@rosa@2016.1\n",
        );
        let packages = parse_synthesis(input).unwrap();
        let package = &packages[0];
        assert_eq!(package.name, "zstd");
        assert_eq!(package.version, "1.4.3");
        assert_eq!(package.release, "1");
        assert_eq!(package.disttag.as_deref(), Some("rosa"));
        assert_eq!(package.distepoch.as_deref(), Some("2016.1"));
    }

    #[test]
    fn rejects_missing_info_and_bad_lines() {
        assert!(parse_synthesis("@requires@libc\n").is_err());
        assert!(parse_synthesis("not a section\n").is_err());
        assert!(parse_synthesis("@info@broken\n").is_err());
    }

    #[test]
    fn reads_gzip_compressed_synthesis() {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(SAMPLE.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let packages = read_synthesis_bytes(&compressed).unwrap();
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].name, "zstd");
    }

    #[test]
    fn writer_matches_urpm_field_order() {
        let pkg = RpmInfo {
            name: "zstd".to_string(),
            version: "1.5.6".to_string(),
            release: "1".to_string(),
            arch: "x86_64".to_string(),
            size: 12345,
            group: "Development/Tools".to_string(),
            summary: "Fast compression".to_string(),
            provides: vec!["zstd[== 1.5.6-1]".to_string()],
            requires: vec!["libc[>= 2.0]".to_string(), "libz[>= 1.0]".to_string()],
            ..Default::default()
        };

        let mut out = Vec::new();
        write_synthesis(&mut out, &[pkg], None).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            concat!(
                "@provides@zstd[== 1.5.6-1]\n",
                "@requires@libc[>= 2.0]@libz[>= 1.0]\n",
                "@summary@Fast compression\n",
                "@filesize@12345\n",
                "@info@zstd-1.5.6-1.x86_64@0@12345@Development/Tools\n"
            )
        );
    }
}
