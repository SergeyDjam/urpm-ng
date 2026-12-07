use crate::UrpmError;
use std::fs;
use std::path::Path;

/// Loads the list of full package names from names.* files.
pub fn load_names_dir<P: AsRef<Path>>(dir: P) -> Result<Vec<String>, UrpmError> {
    let mut names = Vec::new();
    let dir = dir.as_ref();
    if !dir.is_dir() {
        return Ok(names);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if file_name.starts_with("names.") {
            let content = fs::read_to_string(&path)?;
            for line in content.lines() {
                let line = line.trim();
                if !line.is_empty() {
                    names.push(line.to_string());
                }
            }
        }
    }
    Ok(names)
}
