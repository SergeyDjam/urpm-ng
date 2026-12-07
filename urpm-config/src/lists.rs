//! Package policy lists: `skip.list`, `prefer.list`, and `inst.list`.
//!
//! A line is either an exact package name or a `/regex/` pattern. Inline
//! comments start with `#`, matching `urpm::sys::get_packages_list`. The
//! `EOF` marker is ignored.

use std::fs;
use std::path::Path;

use fancy_regex::Regex;

use crate::error::ConfigError;

/// Compiled set of policy rules.
#[derive(Debug, Clone, Default)]
pub struct PatternSet {
    raw: Vec<String>,
    rules: Vec<Rule>,
}

#[derive(Debug, Clone)]
enum Rule {
    Exact(String),
    Regex(Regex),
}

impl PatternSet {
    pub fn empty() -> Self {
        Self::default()
    }

    /// Parses lines, compiling `/regex/` entries.
    pub fn parse_lines<I, S>(lines: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut set = Self::default();
        for line in lines {
            let Some(cleaned) = clean_list_line(line.as_ref()) else {
                continue;
            };
            set.raw.push(cleaned.clone());
            if is_regex(&cleaned) {
                let inner = &cleaned[1..cleaned.len() - 1];
                let regex = Regex::new(inner).map_err(|err| ConfigError::InvalidPattern {
                    pattern: cleaned.clone(),
                    message: err.to_string(),
                })?;
                set.rules.push(Rule::Regex(regex));
            } else {
                set.rules.push(Rule::Exact(cleaned));
            }
        }
        Ok(set)
    }

    /// Loads a list file. A missing file yields an empty set.
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(content) => Self::parse_lines(content.lines()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::empty()),
            Err(err) => Err(ConfigError::io(path, err)),
        }
    }

    /// Original rules without comments, in file order.
    pub fn raw(&self) -> &[String] {
        &self.raw
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Returns `true` when any rule matches the value.
    pub fn matches(&self, value: &str) -> bool {
        self.rules.iter().any(|rule| match rule {
            Rule::Exact(name) => name == value,
            Rule::Regex(regex) => regex.is_match(value).unwrap_or(false),
        })
    }
}

/// Strips inline comments and whitespace; returns `None` for empty lines and
/// the compatibility `EOF` marker.
pub fn clean_list_line(line: &str) -> Option<String> {
    let line = line.split('#').next().unwrap_or("").trim();
    if line.is_empty() || line == "EOF" {
        return None;
    }
    Some(line.to_string())
}

fn is_regex(value: &str) -> bool {
    value.len() >= 2 && value.starts_with('/') && value.ends_with('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_name_does_not_match_prefix() {
        let set = PatternSet::parse_lines(["nano"]).unwrap();
        assert!(set.matches("nano"));
        assert!(!set.matches("nano-extra"));
    }

    #[test]
    fn regexes_are_independent() {
        let input = [
            "/^lib64sqlite3_0/",
            "/^lib64sqlite3-devel/",
            "/^lib64sasl2-plug-sqlite3/",
            "/^kvrt/",
        ];
        let set = PatternSet::parse_lines(input).unwrap();
        assert_eq!(set.raw().len(), 4);
        assert!(set.matches("lib64sqlite3_0-3.50.4-7"));
        assert!(set.matches("lib64sqlite3-devel-3.50.4-7"));
        assert!(set.matches("lib64sasl2-plug-sqlite3-2.1.28-1"));
        assert!(set.matches("kvrt-2024.1-1"));
        assert!(!set.matches("lib64sqlite3"));
    }

    #[test]
    fn comments_and_eof_are_ignored() {
        let input = ["nano # keep", "", "EOF", "/^kvrt/"];
        let set = PatternSet::parse_lines(input).unwrap();
        assert_eq!(set.raw(), ["nano", "/^kvrt/"]);
    }

    #[test]
    fn supports_negative_lookahead() {
        let set =
            PatternSet::parse_lines([r"/^kernel-((?!latest)(?!firmware)(?!headers).)*$/"]).unwrap();
        assert!(set.matches("kernel-desktop-6.1"));
        assert!(set.matches("kernel-modules-6.1"));
        assert!(!set.matches("kernel-latest-6.1"));
        assert!(!set.matches("kernel-firmware-6.1"));
        assert!(!set.matches("kernel-headers-6.1"));
    }

    #[test]
    fn invalid_regex_is_reported() {
        let err = PatternSet::parse_lines(["/[unterminated/"]).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidPattern { .. }));
    }
}
