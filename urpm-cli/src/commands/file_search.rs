use std::path::PathBuf;

use anyhow::{Context, Result};
use fancy_regex::Regex;
use urpm_api::ConfigView;
use urpm_config::{AppConfig, LoadOptions};
use urpm_hdlist::{find_filelists, scan_filelist};
use urpm_media::local_dir_for;

pub struct SearchOptions {
    pub ignore_case: bool,
    pub literal: bool,
    pub separator: String,
}

pub fn run(
    pattern: &str,
    _synthesis_dir: &str,
    config_path: Option<&str>,
    options: SearchOptions,
) -> Result<()> {
    let config = AppConfig::load(LoadOptions {
        config_path: config_path.map(PathBuf::from),
        ..LoadOptions::default()
    })?;
    let cache_root = config
        .root()
        .map(|root| root.join("var/lib/urpmi"))
        .unwrap_or_else(|| PathBuf::from("/var/lib/urpmi"));

    let regex = build_regex(pattern, &options)?;
    for media in config.media().iter().filter(|media| media.enabled) {
        let dir = local_dir_for(&cache_root, &media.name);
        for filelist in find_filelists(&dir) {
            scan_filelist(&filelist, &mut |package, file| {
                if regex.is_match(file).unwrap_or(false) {
                    println!("{package}{}{file}", options.separator);
                }
            })?;
        }
    }
    Ok(())
}

fn build_regex(pattern: &str, options: &SearchOptions) -> Result<Regex> {
    let pattern = if options.literal {
        fancy_regex::escape(pattern).into_owned()
    } else {
        pattern.to_string()
    };
    fancy_regex::RegexBuilder::new(&pattern)
        .case_insensitive(options.ignore_case)
        .build()
        .with_context(|| format!("invalid file search pattern {pattern:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> SearchOptions {
        SearchOptions {
            ignore_case: false,
            literal: false,
            separator: ":".to_string(),
        }
    }

    #[test]
    fn regex_matches_paths_like_urpmf() {
        let regex = build_regex("/usr/bin/bash", &options()).unwrap();
        assert!(regex.is_match("/usr/bin/bash").unwrap());
        assert!(regex.is_match("/usr/bin/bashbug").unwrap());
        assert!(regex.is_match("/usr/bin/bashdb").unwrap());
        assert!(!regex.is_match("/bin/sh").unwrap());
    }

    #[test]
    fn literal_disables_metacharacters() {
        let mut opts = options();
        opts.literal = true;
        let regex = build_regex("[", &opts).unwrap();
        assert!(regex.is_match("/usr/bin/[test").unwrap());

        assert!(build_regex("[", &options()).is_err());
    }

    #[test]
    fn supports_case_insensitive_search() {
        let mut opts = options();
        opts.ignore_case = true;
        let regex = build_regex("BASH", &opts).unwrap();
        assert!(regex.is_match("/usr/bin/bash").unwrap());
    }
}
