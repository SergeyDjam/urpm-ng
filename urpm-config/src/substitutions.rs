//! `$ARCH`, `$RELEASE`, and `$HOST` substitution.

use std::env;
use std::fs;

use regex::Regex;

/// Values substituted into every configuration line before parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Substitutions {
    pub arch: String,
    pub release: String,
    pub host: String,
}

impl Default for Substitutions {
    fn default() -> Self {
        Self::detect()
    }
}

impl Substitutions {
    pub fn new(
        arch: impl Into<String>,
        release: impl Into<String>,
        host: impl Into<String>,
    ) -> Self {
        Self {
            arch: arch.into(),
            release: release.into(),
            host: host.into(),
        }
    }

    /// Detects values from the environment and the host release files.
    ///
    /// Explicit `URPMI_ARCH`, `URPMI_RELEASE`, and `HOSTNAME` variables take
    /// precedence. Missing data falls back to `unknown` instead of failing.
    pub fn detect() -> Self {
        let (file_release, file_arch) = release_info();

        let arch = env::var("URPMI_ARCH")
            .ok()
            .or(file_arch)
            .unwrap_or_else(|| env::consts::ARCH.to_string());

        let release = env::var("URPMI_RELEASE")
            .ok()
            .or(file_release)
            .or_else(os_release_version)
            .unwrap_or_else(|| "unknown".to_string());

        let host = env::var("HOSTNAME")
            .ok()
            .or_else(|| fs::read_to_string("/proc/sys/kernel/hostname").ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "localhost".to_string());

        Self {
            arch,
            release,
            host,
        }
    }

    /// Expands `$NAME` tokens where the following character is not a word
    /// character. Unknown variables are left untouched.
    pub fn expand(&self, input: &str) -> String {
        let replacements = [
            ("ARCH", self.arch.as_str()),
            ("RELEASE", self.release.as_str()),
            ("HOST", self.host.as_str()),
        ];

        let mut out = String::with_capacity(input.len());
        let mut last = 0;
        let mut index = 0;

        while index < input.len() {
            if input.as_bytes()[index] != b'$' {
                index += char_len(&input[index..]);
                continue;
            }

            let mut replaced = false;
            for (name, value) in replacements {
                let start = index + 1;
                if !input[start..].starts_with(name) {
                    continue;
                }
                let end = start + name.len();
                let boundary = input[end..]
                    .chars()
                    .next()
                    .map(|ch| !ch.is_alphanumeric() && ch != '_')
                    .unwrap_or(true);
                if !boundary {
                    continue;
                }
                out.push_str(&input[last..index]);
                out.push_str(value);
                last = end;
                index = end;
                replaced = true;
                break;
            }

            if !replaced {
                index += 1;
            }
        }

        out.push_str(&input[last..]);
        out
    }
}

fn char_len(value: &str) -> usize {
    value.chars().next().map(char::len_utf8).unwrap_or(1)
}

fn release_info() -> (Option<String>, Option<String>) {
    let Ok(text) = fs::read_to_string("/etc/release") else {
        return (None, None);
    };

    if text.to_ascii_lowercase().contains("cauldron") {
        let arch = Regex::new(r"for\s+(\w+)")
            .ok()
            .and_then(|re| re.captures(&text))
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_string());
        return (Some("cauldron".to_string()), arch);
    }

    let re = Regex::new(r"release\s+(\d+(?:\.\d+)*).*?for\s+(\w+)").ok();
    let Some(re) = re else {
        return (None, None);
    };
    let Some(caps) = re.captures(&text) else {
        return (None, None);
    };
    (
        caps.get(1).map(|m| m.as_str().to_string()),
        caps.get(2).map(|m| m.as_str().to_string()),
    )
}

fn os_release_version() -> Option<String> {
    let text = fs::read_to_string("/etc/os-release").ok()?;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("VERSION_ID=") {
            return Some(value.trim_matches('"').to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subs() -> Substitutions {
        Substitutions::new("x86_64", "2016.1", "buildhost")
    }

    #[test]
    fn expands_known_variables() {
        let line = "http://mirror/$ARCH/$RELEASE/$HOST/repo";
        assert_eq!(
            subs().expand(line),
            "http://mirror/x86_64/2016.1/buildhost/repo"
        );
    }

    #[test]
    fn leaves_unknown_and_partial_names() {
        let line = "$UNKNOWN $ARCHIVE $ARCH";
        assert_eq!(subs().expand(line), "$UNKNOWN $ARCHIVE x86_64");
    }

    #[test]
    fn does_not_corrupt_utf8() {
        let line = "путь/$ARCH/репозиторий";
        assert_eq!(subs().expand(line), "путь/x86_64/репозиторий");
    }
}
