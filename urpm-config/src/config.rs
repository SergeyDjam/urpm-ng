//! `urpmi.cfg` parser and the single application configuration.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use urpm_api::{ConfigView, Media, MediaKind};

use crate::error::ConfigError;
use crate::lists::PatternSet;
use crate::substitutions::Substitutions;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/urpmi/urpmi.cfg";
pub const DEFAULT_SKIP_PATH: &str = "/etc/urpmi/skip.list";
pub const DEFAULT_PREFER_PATH: &str = "/etc/urpmi/prefer.list";
pub const DEFAULT_INST_PATH: &str = "/etc/urpmi/inst.list";
pub const DEFAULT_RPMDB_PATH: &str = "/var/lib/rpm";

const NO_PARA_OPTIONS: &[&str] = &[
    "update",
    "ignore",
    "synthesis",
    "noreconfigure",
    "no-suggests",
    "no-media-info",
    "static",
    "virtual",
    "disable-certificate-check",
];

const BOOL_OPTIONS: &[&str] = &[
    "verify-rpm",
    "norebuild",
    "fuzzy",
    "allow-force",
    "allow-nodeps",
    "pre-clean",
    "post-clean",
    "excludedocs",
    "compress",
    "keep",
    "ignoresize",
    "auto",
    "repackage",
    "strict-arch",
    "nopubkey",
    "no-force-req-update",
    "resume",
];

/// Options for loading the application configuration.
#[derive(Debug, Clone)]
pub struct LoadOptions {
    pub config_path: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub skip_path: Option<PathBuf>,
    pub prefer_path: Option<PathBuf>,
    pub inst_path: Option<PathBuf>,
    pub rpmdb_path: Option<PathBuf>,
    pub substitutions: Option<Substitutions>,
    pub read_config_d: bool,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            config_path: None,
            root: None,
            skip_path: None,
            prefer_path: None,
            inst_path: None,
            rpmdb_path: None,
            substitutions: None,
            read_config_d: true,
        }
    }
}

/// Raw result of parsing one or more configuration files.
#[derive(Debug, Clone, Default)]
pub struct UrpmiConfig {
    pub global: BTreeMap<String, String>,
    pub media: Vec<Media>,
    pub warnings: Vec<String>,
}

impl UrpmiConfig {
    /// Parses configuration text.
    pub fn parse(
        input: &str,
        substitutions: &Substitutions,
        filename: Option<&Path>,
    ) -> Result<Self, ConfigError> {
        Parser::new(substitutions, filename).run(input)
    }

    /// Loads a configuration file. `Ok(None)` means the file is absent.
    pub fn load(path: &Path, substitutions: &Substitutions) -> Result<Option<Self>, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, substitutions, Some(path)).map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(ConfigError::io(path, err)),
        }
    }
}

/// Single application configuration shared by all commands.
#[derive(Debug, Clone)]
pub struct AppConfig {
    global: BTreeMap<String, String>,
    media: Vec<Media>,
    skip: PatternSet,
    prefer: PatternSet,
    inst: PatternSet,
    rpmdb_path: PathBuf,
    root: Option<PathBuf>,
    config_path: Option<PathBuf>,
    warnings: Vec<String>,
    substitutions: Substitutions,
}

impl AppConfig {
    /// Loads configuration and policy lists exactly once.
    pub fn load(options: LoadOptions) -> Result<Self, ConfigError> {
        let root = options
            .root
            .or_else(|| env::var_os("URPMI_ROOT").map(PathBuf::from));

        let config_path = options
            .config_path
            .unwrap_or_else(|| under_root(root.as_deref(), DEFAULT_CONFIG_PATH));
        let substitutions = options.substitutions.unwrap_or_else(Substitutions::detect);

        let mut warnings = Vec::new();
        let mut parsed = match UrpmiConfig::load(&config_path, &substitutions)? {
            Some(config) => config,
            None => {
                warnings.push(format!(
                    "config file {} not found; using defaults",
                    config_path.display()
                ));
                UrpmiConfig::default()
            }
        };
        warnings.append(&mut parsed.warnings);

        if options.read_config_d {
            load_config_fragments(&config_path, &substitutions, &mut parsed, &mut warnings)?;
        }

        let skip_path = options
            .skip_path
            .unwrap_or_else(|| under_root(root.as_deref(), DEFAULT_SKIP_PATH));
        let prefer_path = options
            .prefer_path
            .unwrap_or_else(|| under_root(root.as_deref(), DEFAULT_PREFER_PATH));
        let inst_path = options
            .inst_path
            .unwrap_or_else(|| under_root(root.as_deref(), DEFAULT_INST_PATH));

        let rpmdb_path = options
            .rpmdb_path
            .or_else(|| env::var_os("RPMDBPATH").map(PathBuf::from))
            .unwrap_or_else(|| under_root(root.as_deref(), DEFAULT_RPMDB_PATH));

        Ok(Self {
            global: parsed.global,
            media: parsed.media,
            skip: PatternSet::from_file(&skip_path)?,
            prefer: PatternSet::from_file(&prefer_path)?,
            inst: PatternSet::from_file(&inst_path)?,
            rpmdb_path,
            root,
            config_path: Some(config_path),
            warnings,
            substitutions,
        })
    }

    /// Non-fatal diagnostics collected while loading.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn substitutions(&self) -> &Substitutions {
        &self.substitutions
    }

    /// Raw options of a media entry.
    pub fn media_options(&self, name: &str) -> Option<&BTreeMap<String, String>> {
        self.media
            .iter()
            .find(|media| media.name == name)
            .map(|media| &media.options)
    }

    pub fn matches_skip(&self, value: &str) -> bool {
        self.skip.matches(value)
    }

    pub fn matches_prefer(&self, value: &str) -> bool {
        self.prefer.matches(value)
    }

    pub fn matches_inst(&self, value: &str) -> bool {
        self.inst.matches(value)
    }

    /// Serializes the loaded configuration in `urpmi.cfg` syntax.
    pub fn to_config_string(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        for (key, value) in &self.global {
            out.push_str(&format!("  {}: {}\n", key, value));
        }
        out.push_str("}\n");

        for media in &self.media {
            out.push('\n');
            let mut header = escape_media_field(&media.name);
            if !media.url.is_empty() {
                header.push(' ');
                header.push_str(&escape_media_field(&media.url));
            }
            out.push_str(&header);
            out.push_str(" {\n");
            for (key, value) in &media.options {
                if value == "1" {
                    out.push_str(&format!("  {}\n", key));
                } else {
                    out.push_str(&format!("  {}: {}\n", key, value));
                }
            }
            out.push_str("}\n");
        }

        out
    }
}

impl ConfigView for AppConfig {
    fn global(&self, key: &str) -> Option<&str> {
        self.global.get(key).map(String::as_str)
    }

    fn media(&self) -> &[Media] {
        &self.media
    }

    fn skip_patterns(&self) -> &[String] {
        self.skip.raw()
    }

    fn prefer_patterns(&self) -> &[String] {
        self.prefer.raw()
    }

    fn inst_patterns(&self) -> &[String] {
        self.inst.raw()
    }

    fn rpmdb_path(&self) -> &Path {
        &self.rpmdb_path
    }

    fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    fn config_path(&self) -> Option<&PathBuf> {
        self.config_path.as_ref()
    }
}

fn load_config_fragments(
    config_path: &Path,
    substitutions: &Substitutions,
    parsed: &mut UrpmiConfig,
    warnings: &mut Vec<String>,
) -> Result<(), ConfigError> {
    let Some(parent) = config_path.parent() else {
        return Ok(());
    };
    let dir = parent.join("urpmicfg.d");
    if !dir.is_dir() {
        return Ok(());
    }

    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|err| ConfigError::io(&dir, err))? {
        let entry = entry.map_err(|err| ConfigError::io(&dir, err))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("cfg") {
            files.push(path);
        }
    }
    files.sort();

    for file in files {
        let Some(fragment) = UrpmiConfig::load(&file, substitutions)? else {
            continue;
        };
        for (key, value) in fragment.global {
            match parsed.global.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => {
                    warnings.push(format!(
                        "global option '{}' from {} is ignored",
                        entry.key(),
                        file.display()
                    ));
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(value);
                }
            }
        }
        for media in fragment.media {
            if parsed
                .media
                .iter()
                .any(|existing| existing.name == media.name)
            {
                return Err(ConfigError::DuplicateMedium(media.name));
            }
            parsed.media.push(media);
        }
        warnings.extend(fragment.warnings);
    }

    Ok(())
}

fn under_root(root: Option<&Path>, absolute: &str) -> PathBuf {
    match root {
        Some(root) => root.join(absolute.trim_start_matches('/')),
        None => PathBuf::from(absolute),
    }
}

struct Parser<'a> {
    substitutions: &'a Substitutions,
    file: String,
    filename: Option<PathBuf>,
    global: BTreeMap<String, String>,
    media: Vec<Media>,
    warnings: Vec<String>,
    current: Option<Block>,
}

#[derive(Debug, Default)]
struct Block {
    name: Option<String>,
    url: Option<String>,
    options: BTreeMap<String, String>,
}

impl<'a> Parser<'a> {
    fn new(substitutions: &'a Substitutions, filename: Option<&Path>) -> Self {
        Self {
            substitutions,
            file: filename
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "<memory>".to_string()),
            filename: filename.map(Path::to_path_buf),
            global: BTreeMap::new(),
            media: Vec::new(),
            warnings: Vec::new(),
            current: None,
        }
    }

    fn run(mut self, input: &str) -> Result<UrpmiConfig, ConfigError> {
        let mut last_line = 1;

        for (index, raw) in input.lines().enumerate() {
            let line_no = index + 1;
            last_line = line_no;

            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            let line = self.substitutions.expand(trimmed);

            if line == "}" {
                self.close_block(line_no)?;
                continue;
            }

            if line == "{" {
                if self.current.is_some() {
                    return Err(self.syntax(line_no, "nested block is not allowed"));
                }
                self.current = Some(Block::default());
                continue;
            }

            if let Some(header) = line.strip_suffix('{') {
                if self.current.is_some() {
                    return Err(self.syntax(line_no, "nested block is not allowed"));
                }
                let fields = split_fields(header.trim());
                let (name, url) = match fields.as_slice() {
                    [name] => (name.clone(), None),
                    [name, url] => (name.clone(), Some(url.clone())),
                    _ => {
                        return Err(self
                            .syntax(line_no, "expected `[name [url]] {' for a medium definition"))
                    }
                };
                self.current = Some(Block {
                    name: Some(name),
                    url,
                    options: BTreeMap::new(),
                });
                continue;
            }

            let warning = if let Some(block) = self.current.as_mut() {
                parse_option(&mut block.options, &line)
            } else {
                parse_option(&mut self.global, &line)
            };
            if let Some(message) = warning {
                self.warnings
                    .push(format!("{}:{}: {}", self.file, line_no, message));
            }
        }

        if self.current.is_some() {
            return Err(self.syntax(last_line, "unclosed block at end of file"));
        }

        Ok(UrpmiConfig {
            global: self.global,
            media: self.media,
            warnings: self.warnings,
        })
    }

    fn close_block(&mut self, line: usize) -> Result<(), ConfigError> {
        let Some(block) = self.current.take() else {
            return Err(self.syntax(line, "unexpected `}' without an open block"));
        };

        match block.name {
            None => {
                for (key, value) in block.options {
                    self.global.insert(key, value);
                }
            }
            Some(name) => {
                if self.media.iter().any(|media| media.name == name) {
                    return Err(ConfigError::DuplicateMedium(name));
                }
                let url = block.url.unwrap_or_default();
                self.media
                    .push(build_media(name, url, block.options, self.filename.clone()));
            }
        }

        Ok(())
    }

    fn syntax(&self, line: usize, message: impl Into<String>) -> ConfigError {
        ConfigError::Syntax {
            file: self.file.clone(),
            line,
            message: message.into(),
        }
    }
}

fn build_media(
    name: String,
    url: String,
    options: BTreeMap<String, String>,
    filename: Option<PathBuf>,
) -> Media {
    let kind = MediaKind::from_url(&url);
    let enabled = !flag(&options, "ignore");
    let update = flag(&options, "update");
    let with_synthesis = options
        .get("with_synthesis")
        .map(|value| present(value))
        .unwrap_or(false)
        || flag(&options, "with-synthesis")
        || flag(&options, "synthesis");
    let media_info_dir = options
        .get("media_info_dir")
        .or_else(|| options.get("media-info-dir"))
        .cloned();
    let mirrorlist = options.get("mirrorlist").cloned();
    let key_ids = options
        .get("key-ids")
        .map(|value| split_tokens(value))
        .unwrap_or_default();

    Media {
        name,
        url,
        kind,
        enabled,
        update,
        with_synthesis,
        media_info_dir,
        key_ids,
        mirrorlist,
        options,
        filename,
    }
}

fn flag(options: &BTreeMap<String, String>, key: &str) -> bool {
    options.get(key).map(|value| truthy(value)).unwrap_or(false)
}

fn truthy(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "yes" | "true" | "on"
    )
}

/// Presence semantics for path-valued options: a non-empty value other than an
/// explicit negative enables the feature.
fn present(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && !matches!(
            value.to_ascii_lowercase().as_str(),
            "0" | "no" | "false" | "off"
        )
}

fn split_tokens(value: &str) -> Vec<String> {
    value
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

/// Parses one option line. Returns a warning message for unknown lines.
fn parse_option(options: &mut BTreeMap<String, String>, line: &str) -> Option<String> {
    if line == "modified" {
        return None;
    }

    if NO_PARA_OPTIONS.contains(&line) {
        options.insert(line.to_string(), "1".to_string());
        return None;
    }

    if try_parse_boolean(options, line) {
        return None;
    }

    let Some((key, value)) = line.split_once(':') else {
        return Some(format!("unknown line `{line}'"));
    };
    let key = key.trim();
    if key.is_empty()
        || !key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Some(format!("unknown line `{line}'"));
    }

    options.insert(normalize_key(key), strip_quotes(value.trim()).to_string());
    None
}

fn try_parse_boolean(options: &mut BTreeMap<String, String>, line: &str) -> bool {
    let (key, value) = match line.split_once(':') {
        Some((key, value)) => (key.trim(), Some(value.trim())),
        None => (line.trim(), None),
    };

    if BOOL_OPTIONS.contains(&key) {
        options.insert(key.to_string(), bool_value(value, false));
        return true;
    }

    if let Some(base) = key.strip_prefix("no-") {
        if BOOL_OPTIONS.contains(&base) {
            options.insert(base.to_string(), bool_value(value, true));
            return true;
        }
    }

    false
}

fn bool_value(value: Option<&str>, negated: bool) -> String {
    let truthy = match value {
        None => true,
        Some(value) => {
            value.is_empty() || matches!(value.to_ascii_lowercase().as_str(), "yes" | "on" | "1")
        }
    };
    if truthy ^ negated {
        "1".to_string()
    } else {
        "0".to_string()
    }
}

fn normalize_key(key: &str) -> String {
    match key {
        "key_ids" => "key-ids".to_string(),
        other => other.to_string(),
    }
}

fn strip_quotes(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0] as char;
        let last = bytes[bytes.len() - 1] as char;
        if (first == '\'' || first == '"') && first == last {
            return &value[1..value.len() - 1];
        }
    }
    value
}

/// Splits a media header into fields. Escaped whitespace stays inside a field.
fn split_fields(input: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.peek().copied() {
                if next.is_whitespace() {
                    current.push(next);
                    chars.next();
                    continue;
                }
            }
            current.push('\\');
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                fields.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }

    if !current.is_empty() {
        fields.push(current);
    }

    fields
}

/// Appends a media block to a configuration file.
pub fn add_media(config_path: &Path, name: &str, url: &str) -> Result<(), ConfigError> {
    let substitutions = Substitutions::detect();
    if let Some(config) = UrpmiConfig::load(config_path, &substitutions)? {
        if config.media.iter().any(|media| media.name == name) {
            return Err(ConfigError::DuplicateMedium(name.to_string()));
        }
    }

    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).map_err(|err| ConfigError::io(parent, err))?;
    }

    let mut text = fs::read_to_string(config_path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.trim().is_empty() {
        text.push('\n');
    }
    text.push_str(&format!(
        "{} {} {{\n}}\n",
        escape_media_field(name),
        escape_media_field(url)
    ));

    fs::write(config_path, text).map_err(|err| ConfigError::io(config_path, err))
}

/// Removes the first media block with the given name.
pub fn remove_media(config_path: &Path, name: &str) -> Result<bool, ConfigError> {
    let substitutions = Substitutions::detect();
    let Some(config) = UrpmiConfig::load(config_path, &substitutions)? else {
        return Ok(false);
    };
    if !config.media.iter().any(|media| media.name == name) {
        return Ok(false);
    }

    let text = fs::read_to_string(config_path).map_err(|err| ConfigError::io(config_path, err))?;
    let mut output = Vec::new();
    let mut skipping = false;

    for raw in text.lines() {
        let expanded = substitutions.expand(raw.trim());
        if skipping {
            if expanded == "}" {
                skipping = false;
            }
            continue;
        }

        if let Some(header) = expanded.strip_suffix('{') {
            let fields = split_fields(header.trim());
            if matches!(fields.len(), 1 | 2) && fields[0] == name {
                skipping = true;
                continue;
            }
        }

        output.push(raw);
    }

    let mut result = output.join("\n");
    if text.ends_with('\n') {
        result.push('\n');
    }
    fs::write(config_path, result).map_err(|err| ConfigError::io(config_path, err))?;
    Ok(true)
}

fn escape_media_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_whitespace() {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subs() -> Substitutions {
        Substitutions::new("x86_64", "2016.1", "buildhost")
    }

    #[test]
    fn parses_global_and_media() {
        let input = r#"
# comment
{
  downloader: curl
  proxy: http://proxy:3128
}

Core http://mirror/$ARCH/ {
  update
  key-ids: 1234abcd
  with_synthesis: ../media_info/synthesis.hdlist_core.cz
}

Local /var/local/repo {
  ignore
}
"#;
        let config = UrpmiConfig::parse(input, &subs(), None).unwrap();
        assert_eq!(
            config.global.get("downloader").map(String::as_str),
            Some("curl")
        );
        assert_eq!(config.media.len(), 2);

        let core = &config.media[0];
        assert_eq!(core.name, "Core");
        assert_eq!(core.url, "http://mirror/x86_64/");
        assert!(core.update);
        assert!(core.with_synthesis);
        assert_eq!(
            core.key_ids.iter().map(String::as_str).collect::<Vec<_>>(),
            ["1234abcd"]
        );
        assert!(core.enabled);

        let local = &config.media[1];
        assert_eq!(local.name, "Local");
        assert_eq!(local.kind, MediaKind::Local);
        assert!(!local.enabled);
    }

    #[test]
    fn supports_escaped_spaces_in_media_name() {
        let input = "Core\\ Media http://example/ {\n}\n";
        let config = UrpmiConfig::parse(input, &subs(), None).unwrap();
        assert_eq!(config.media[0].name, "Core Media");
    }

    #[test]
    fn duplicate_media_is_an_error() {
        let input = "Core http://a/ {\n}\nCore http://b/ {\n}\n";
        let err = UrpmiConfig::parse(input, &subs(), None).unwrap_err();
        assert!(matches!(err, ConfigError::DuplicateMedium(name) if name == "Core"));
    }

    #[test]
    fn boolean_options_are_normalized() {
        let input = r#"
Core http://a/ {
  verify-rpm: no
  no-verify-rpm
  strict-arch
  no-force-req-update
  allow-nodeps: no
}
"#;
        let config = UrpmiConfig::parse(input, &subs(), None).unwrap();
        let options = &config.media[0].options;
        assert_eq!(options.get("verify-rpm").map(String::as_str), Some("0"));
        assert_eq!(options.get("strict-arch").map(String::as_str), Some("1"));
        assert_eq!(
            options.get("no-force-req-update").map(String::as_str),
            Some("1")
        );
        assert_eq!(options.get("allow-nodeps").map(String::as_str), Some("0"));
    }

    #[test]
    fn rejects_nested_and_unclosed_blocks() {
        assert!(matches!(
            UrpmiConfig::parse("{ {\n", &subs(), None),
            Err(ConfigError::Syntax { .. })
        ));
        assert!(matches!(
            UrpmiConfig::parse("Core http://a/ {\n", &subs(), None),
            Err(ConfigError::Syntax { .. })
        ));
        assert!(matches!(
            UrpmiConfig::parse("}\n", &subs(), None),
            Err(ConfigError::Syntax { .. })
        ));
    }

    #[test]
    fn unknown_lines_become_warnings() {
        let input = "Core http://a/ {\n  what is this\n}\n";
        let config = UrpmiConfig::parse(input, &subs(), None).unwrap();
        assert_eq!(config.warnings.len(), 1);
        assert!(config.warnings[0].contains("unknown line"));
    }

    #[test]
    fn split_fields_keeps_escaped_space() {
        assert_eq!(
            split_fields(r"Core\ Media http://a/"),
            ["Core Media", "http://a/"]
        );
    }
}
