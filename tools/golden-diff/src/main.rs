use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{bail, Result};
use clap::Parser;
use similar::TextDiff;

#[derive(Debug, Parser)]
#[command(name = "urpm-golden", about = "Compare urpm-ng with reference tools")]
struct Args {
    /// Reference executable (for example urpmi or urpmq).
    #[arg(long)]
    reference: String,

    /// Candidate executable (for example target/release/urpm-ng).
    #[arg(long)]
    candidate: String,

    /// Sort normalized lines before comparison.
    #[arg(long)]
    sort_lines: bool,

    /// Run the reference once before capturing, to refresh shared caches.
    ///
    /// Media-updating commands mutate the cache under `/var/lib/urpmi`.
    /// Without a warm-up the reference updates it and the candidate then
    /// reports the media as already up-to-date, producing a false diff.
    #[arg(long)]
    warmup: bool,

    /// Replace text in both outputs, repeated as FROM=TO.
    #[arg(long = "replace")]
    replacements: Vec<String>,

    /// Directory for captured stdout/stderr artifacts.
    #[arg(long)]
    artifact_dir: Option<PathBuf>,

    /// Extra argument prepended to the reference command.
    #[arg(long = "reference-arg", value_name = "ARG")]
    reference_args: Vec<String>,

    /// Extra argument prepended to the candidate command.
    #[arg(long = "candidate-arg", value_name = "ARG")]
    candidate_args: Vec<String>,

    /// Arguments passed to both executables.
    #[arg(last = true)]
    command_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OutputData {
    stdout: String,
    stderr: String,
    code: Option<i32>,
}

#[derive(Debug, Clone)]
struct NormalizeOptions {
    sort_lines: bool,
    replacements: Vec<(String, String)>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let normalize = NormalizeOptions {
        sort_lines: args.sort_lines,
        replacements: parse_replacements(&args.replacements)?,
    };

    let reference_args = with_prefix(&args.reference_args, &args.command_args);
    let candidate_args = with_prefix(&args.candidate_args, &args.command_args);

    if args.warmup {
        // Discard the output: this run only brings shared caches (for example
        // the media synthesis under /var/lib/urpmi) to a common state.
        let _ = run(&args.reference, &reference_args)?;
    }

    let reference = run(&args.reference, &reference_args)?;
    let candidate = run(&args.candidate, &candidate_args)?;

    if let Some(dir) = &args.artifact_dir {
        write_artifacts(dir, &reference, &candidate)?;
    }

    let matched = compare(&reference, &candidate, &normalize);
    if !matched {
        print_diff("stdout", &reference.stdout, &candidate.stdout, &normalize);
        print_diff("stderr", &reference.stderr, &candidate.stderr, &normalize);
        if reference.code != candidate.code {
            println!(
                "exit code: reference={:?}, candidate={:?}",
                reference.code, candidate.code
            );
        }
        bail!("output mismatch");
    }

    println!("OK: outputs match");
    Ok(())
}

fn with_prefix(prefix: &[String], args: &[String]) -> Vec<String> {
    let mut combined = Vec::with_capacity(prefix.len() + args.len());
    combined.extend_from_slice(prefix);
    combined.extend_from_slice(args);
    combined
}

fn run(binary: &str, args: &[String]) -> Result<OutputData> {
    let output = Command::new(binary)
        .args(args)
        .output()
        .map_err(|err| anyhow::anyhow!("failed to run {binary}: {err}"))?;
    Ok(OutputData {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code(),
    })
}

fn parse_replacements(values: &[String]) -> Result<Vec<(String, String)>> {
    values
        .iter()
        .map(|value| {
            let Some((from, to)) = value.split_once('=') else {
                bail!("invalid --replace value {value:?}; expected FROM=TO");
            };
            Ok((from.to_string(), to.to_string()))
        })
        .collect()
}

fn normalize(text: &str, options: &NormalizeOptions) -> String {
    let mut normalized = text.replace("\r\n", "\n");
    for (from, to) in &options.replacements {
        normalized = normalized.replace(from, to);
    }

    let mut lines: Vec<String> = normalized
        .lines()
        .map(|line| normalize_choices(&normalize_already_installed(line.trim_end())))
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if options.sort_lines {
        lines.sort();
    }

    if lines.is_empty() {
        String::new()
    } else {
        let mut result = lines.join("\n");
        result.push('\n');
        result
    }
}

/// Perl reports already-installed packages in hash order. The order carries no
/// meaning, so sort the comma-separated list before comparing.
fn normalize_already_installed(line: &str) -> String {
    let Some(rest) = line.strip_prefix("Packages ") else {
        return line.to_string();
    };
    let Some(list) = rest.strip_suffix(" are already installed") else {
        return line.to_string();
    };
    let mut names: Vec<&str> = list.split(", ").collect();
    names.sort_unstable();
    format!("Packages {} are already installed", names.join(", "))
}

/// urpmq prints alternative matches (`a|b`) in Perl hash order. The order is
/// not meaningful, so sort the alternatives before comparing.
fn normalize_choices(line: &str) -> String {
    if !line.contains('|') {
        return line.to_string();
    }
    let mut choices: Vec<&str> = line.split('|').collect();
    choices.sort_unstable();
    choices.join("|")
}

fn compare(reference: &OutputData, candidate: &OutputData, options: &NormalizeOptions) -> bool {
    normalize(&reference.stdout, options) == normalize(&candidate.stdout, options)
        && normalize(&reference.stderr, options) == normalize(&candidate.stderr, options)
        && reference.code == candidate.code
}

fn print_diff(label: &str, reference: &str, candidate: &str, options: &NormalizeOptions) {
    let reference = normalize(reference, options);
    let candidate = normalize(candidate, options);
    if reference == candidate {
        return;
    }

    let diff = TextDiff::from_lines(&reference, &candidate);
    println!("--- {label}");
    for change in diff.iter_all_changes() {
        let sign = match change.tag() {
            similar::ChangeTag::Delete => "-",
            similar::ChangeTag::Insert => "+",
            similar::ChangeTag::Equal => " ",
        };
        print!("{sign}{change}");
    }
}

fn write_artifacts(dir: &PathBuf, reference: &OutputData, candidate: &OutputData) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join("reference.stdout"), &reference.stdout)?;
    fs::write(dir.join("reference.stderr"), &reference.stderr)?;
    fs::write(dir.join("candidate.stdout"), &candidate.stdout)?;
    fs::write(dir.join("candidate.stderr"), &candidate.stderr)?;
    fs::write(
        dir.join("exit-codes"),
        format!(
            "reference={:?}\ncandidate={:?}\n",
            reference.code, candidate.code
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> NormalizeOptions {
        NormalizeOptions {
            sort_lines: false,
            replacements: Vec::new(),
        }
    }

    #[test]
    fn normalizes_line_endings_and_trailing_spaces() {
        let text = "a  \r\nb\t\r\n\r\n";
        assert_eq!(normalize(text, &opts()), "a\nb\n");
    }

    #[test]
    fn sorts_lines_on_request() {
        let mut options = opts();
        options.sort_lines = true;
        assert_eq!(normalize("b\na\n", &options), "a\nb\n");
    }

    #[test]
    fn applies_replacements() {
        let mut options = opts();
        options.replacements = vec![("urpm-ng".to_string(), "urpmi".to_string())];
        assert_eq!(normalize("urpm-ng: ok\n", &options), "urpmi: ok\n");
    }

    #[test]
    fn sorts_already_installed_package_lists() {
        let line = "Packages lib64z1-1.3.2-1-R110.x86_64, glibc-2.24-11-rosa2016.1.x86_64, lib64ncursesw6-6.5-3-R110.x86_64 are already installed";
        assert_eq!(
            normalize_already_installed(line),
            "Packages glibc-2.24-11-rosa2016.1.x86_64, lib64ncursesw6-6.5-3-R110.x86_64, lib64z1-1.3.2-1-R110.x86_64 are already installed"
        );
        assert_eq!(
            normalize_already_installed("Package nano-1-1.x86_64 is already installed"),
            "Package nano-1-1.x86_64 is already installed"
        );
    }

    #[test]
    fn sorts_alternative_choices() {
        assert_eq!(
            normalize_choices("glibc-2.24-6-rosa2016.1.x86_64|glibc-2.24-11-rosa2016.1.x86_64"),
            "glibc-2.24-11-rosa2016.1.x86_64|glibc-2.24-6-rosa2016.1.x86_64"
        );
        assert_eq!(normalize_choices("glibc|glibc"), "glibc|glibc");
        assert_eq!(normalize_choices("nano"), "nano");
    }

    #[test]
    fn prepends_per_binary_arguments() {
        let prefix = vec!["query".to_string()];
        let tail = vec!["--list".to_string()];
        assert_eq!(with_prefix(&prefix, &tail), ["query", "--list"]);
        assert_eq!(with_prefix(&[], &tail), ["--list"]);
    }

    #[test]
    fn compares_stdout_stderr_and_code() {
        let reference = OutputData {
            stdout: "same\n".to_string(),
            stderr: String::new(),
            code: Some(0),
        };
        assert!(compare(&reference, &reference, &opts()));

        let mut candidate = reference.clone();
        candidate.code = Some(1);
        assert!(!compare(&reference, &candidate, &opts()));
    }
}
