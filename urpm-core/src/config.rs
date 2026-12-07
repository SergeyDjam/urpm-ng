use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{MediaType, Repo, UrpmError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrpmiConfig {
    pub global_options: HashMap<String, String>,
    pub media: Vec<Repo>,
}

impl UrpmiConfig {
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self, UrpmError> {
        let content = fs::read_to_string(path)?;
        Self::parse(&content)
    }

    pub fn parse(input: &str) -> Result<Self, UrpmError> {
        let mut global_options = HashMap::new();
        let mut media = Vec::new();
        let mut current_section: Option<String> = None;

        for line in input.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                current_section = Some(line[1..line.len() - 1].to_string());
                continue;
            }

            if let Some((key, value)) = line.split_once('=') {
                let key = key.trim().to_lowercase();
                let value = value.trim();
                match current_section.as_deref() {
                    Some("media") => {
                        // Some configurations describe media via key-value pairs,
                        // e.g. name=Core url=http://...
                        // Handle them here.
                        match key.as_str() {
                            "name" => {
                                // Create an entry with a name; url is empty for now.
                                media.push(Repo {
                                    name: value.to_string(),
                                    url: String::new(),
                                    media_type: MediaType::Local,
                                    enabled: true,
                                });
                            }
                            "url" => {
                                // Append url to the last added entry.
                                if let Some(last) = media.last_mut() {
                                    last.url = value.to_string();
                                    last.media_type = MediaType::from_url(value);
                                }
                            }
                            _ => {}
                        }
                    }
                    Some("options") => {
                        global_options.insert(key, value.to_string());
                    }
                    _ => {}
                }
            } else {
                // Line without '='.
                if current_section.as_deref() == Some("media") {
                    // Expected format: "name url"
                    let parts: Vec<&str> = line.splitn(2, ' ').collect();
                    let name = parts[0].to_string();
                    let url = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
                    let media_type = if url.is_empty() {
                        MediaType::Local
                    } else {
                        MediaType::from_url(&url)
                    };
                    media.push(Repo {
                        name,
                        url,
                        media_type,
                        enabled: true,
                    });
                }
            }
        }

        Ok(UrpmiConfig {
            global_options,
            media,
        })
    }

    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<(), UrpmError> {
        let mut content = String::new();
        content.push_str("[options]\n");
        for (k, v) in &self.global_options {
            content.push_str(&format!("{}={}\n", k, v));
        }
        content.push_str("\n[media]\n");
        for m in &self.media {
            // Write in "name url" format.
            if m.url.is_empty() {
                content.push_str(&format!("{}\n", m.name));
            } else {
                content.push_str(&format!("{} {}\n", m.name, m.url));
            }
        }
        fs::write(path, content)?;
        Ok(())
    }
}
