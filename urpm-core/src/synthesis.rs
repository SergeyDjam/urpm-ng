use crate::{RpmPackage, UrpmError};
use flate2::read::GzDecoder;
use std::fs;
use std::io::Read;
use std::path::Path;

/// Loads all available packages from the synthesis directory (/var/lib/urpmi).
pub fn load_synthesis_dir<P: AsRef<Path>>(dir: P) -> Result<Vec<RpmPackage>, UrpmError> {
    let mut packages = Vec::new();
    let dir = dir.as_ref();
    if !dir.is_dir() {
        return Err(UrpmError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "synthesis dir not found",
        )));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if file_name.starts_with("synthesis.hdlist.") && file_name.ends_with(".cz") {
            let mut file = fs::File::open(&path)?;
            let mut decoder = GzDecoder::new(&mut file);
            let mut data = Vec::new();
            decoder.read_to_end(&mut data)?;
            // Parse hdlist.
            if let Ok(pkgs) = parse_hdlist(&data) {
                packages.extend(pkgs);
            }
        }
    }
    Ok(packages)
}

/// Primitive hdlist parser (binary RPM header format).
fn parse_hdlist(data: &[u8]) -> Result<Vec<RpmPackage>, UrpmError> {
    let mut packages = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        if let Some(pos) = data[offset..]
            .windows(4)
            .position(|w| w == b"\x8e\xad\xe8\x01")
        {
            let start = offset + pos;
            if start + 8 > data.len() {
                break;
            }
            let index_count = u16::from_be_bytes([data[start + 4], data[start + 5]]) as usize;
            let header_size = 8 + index_count * 16;
            if start + header_size > data.len() {
                offset = start + 1;
                continue;
            }
            let header_end = start + header_size;
            if let Some(pkg) = parse_rpm_header(&data[start..header_end], &data[header_end..]) {
                packages.push(pkg);
            }
            offset = header_end;
        } else {
            break;
        }
    }
    Ok(packages)
}

fn parse_rpm_header(header: &[u8], data_after: &[u8]) -> Option<RpmPackage> {
    let index_count = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut name = String::new();
    let mut version = String::new();
    let mut release = String::new();
    let mut arch = String::new();
    let mut summary = String::new();
    let mut description = String::new();
    let mut size = 0u64;
    let mut requires = Vec::new();
    let mut provides = Vec::new();
    let mut conflicts = Vec::new();
    let mut obsoletes = Vec::new();
    let mut files = Vec::new();

    for i in 0..index_count {
        let entry_start = 8 + i * 16;
        if entry_start + 16 > header.len() {
            break;
        }
        let tag = u32::from_be_bytes([
            header[entry_start],
            header[entry_start + 1],
            header[entry_start + 2],
            header[entry_start + 3],
        ]);
        let _data_type = u32::from_be_bytes([
            header[entry_start + 4],
            header[entry_start + 5],
            header[entry_start + 6],
            header[entry_start + 7],
        ]);
        let offset = u32::from_be_bytes([
            header[entry_start + 8],
            header[entry_start + 9],
            header[entry_start + 10],
            header[entry_start + 11],
        ]);
        let count = u32::from_be_bytes([
            header[entry_start + 12],
            header[entry_start + 13],
            header[entry_start + 14],
            header[entry_start + 15],
        ]);

        let off = offset as usize;
        match tag {
            1000 => name = get_string(data_after, off, count as usize).unwrap_or_default(),
            1001 => version = get_string(data_after, off, count as usize).unwrap_or_default(),
            1002 => release = get_string(data_after, off, count as usize).unwrap_or_default(),
            1022 => arch = get_string(data_after, off, count as usize).unwrap_or_default(),
            1004 => summary = get_string(data_after, off, count as usize).unwrap_or_default(),
            1005 => description = get_string(data_after, off, count as usize).unwrap_or_default(),
            1009 => size = get_u64(data_after, off).unwrap_or(0),
            1047 => {
                if let Some(s) = get_string_array(data_after, off, count as usize) {
                    requires = s;
                }
            }
            1049 => {
                if let Some(s) = get_string_array(data_after, off, count as usize) {
                    provides = s;
                }
            }
            1054 => {
                if let Some(s) = get_string_array(data_after, off, count as usize) {
                    conflicts = s;
                }
            }
            1055 => {
                if let Some(s) = get_string_array(data_after, off, count as usize) {
                    obsoletes = s;
                }
            }
            1029 => {
                if let Some(s) = get_string_array(data_after, off, count as usize) {
                    files = s;
                }
            }
            _ => {}
        }
    }

    if name.is_empty() {
        return None;
    }

    Some(RpmPackage {
        name,
        epoch: 0,
        version,
        release,
        arch,
        size,
        summary,
        description,
        requires,
        provides,
        conflicts,
        obsoletes,
        files,
    })
}

fn get_string(data: &[u8], off: usize, _len: usize) -> Option<String> {
    if off >= data.len() {
        return None;
    }
    let end = data[off..]
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(data.len() - off);
    String::from_utf8(data[off..off + end].to_vec()).ok()
}

fn get_string_array(data: &[u8], off: usize, count: usize) -> Option<Vec<String>> {
    let mut off = off;
    let mut res = Vec::new();
    for _ in 0..count {
        if off >= data.len() {
            break;
        }
        let s = get_string(data, off, 0)?;
        off += s.len() + 1;
        res.push(s);
    }
    Some(res)
}

fn get_u64(data: &[u8], off: usize) -> Option<u64> {
    if off + 8 > data.len() {
        None
    } else {
        Some(u64::from_be_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]))
    }
}
