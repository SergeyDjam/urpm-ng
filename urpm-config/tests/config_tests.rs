use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use urpm_api::ConfigView;
use urpm_config::{AppConfig, LoadOptions, Substitutions};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "urpm-config-{tag}-{}-{nanos}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.0.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn substitutions() -> Substitutions {
    Substitutions::new("x86_64", "2016.1", "buildhost")
}

fn load_options(config: PathBuf, skip: PathBuf, prefer: PathBuf, inst: PathBuf) -> LoadOptions {
    LoadOptions {
        config_path: Some(config),
        skip_path: Some(skip),
        prefer_path: Some(prefer),
        inst_path: Some(inst),
        substitutions: Some(substitutions()),
        read_config_d: false,
        ..LoadOptions::default()
    }
}

#[test]
fn loads_config_and_policy_lists() {
    let dir = TempDir::new("load");
    let config = dir.write(
        "urpmi.cfg",
        r#"
{
  downloader: curl
  proxy: http://proxy:3128
}

Core http://mirror/$ARCH/$RELEASE/ {
  update
  with_synthesis: ../media_info/synthesis.hdlist_core.cz
  key-ids: 1234abcd, 5678efgh
}
"#,
    );
    let skip = dir.write(
        "skip.list",
        "/^lib64sqlite3_0/\n/^kvrt/\nnano # exact\nEOF\n",
    );
    let prefer = dir.write("prefer.list", "nano\n");
    let inst = dir.write("inst.list", "kernel\n");

    let cfg = AppConfig::load(load_options(config, skip, prefer, inst)).expect("load");

    assert_eq!(cfg.global("downloader"), Some("curl"));
    assert_eq!(cfg.media().len(), 1);

    let core = &cfg.media()[0];
    assert_eq!(core.name, "Core");
    assert_eq!(core.url, "http://mirror/x86_64/2016.1/");
    assert!(core.update);
    assert!(core.with_synthesis);
    assert_eq!(core.key_ids, vec!["1234abcd", "5678efgh"]);

    assert!(cfg.matches_skip("lib64sqlite3_0-3.50.4-7"));
    assert!(cfg.matches_skip("kvrt-2024.1-1"));
    assert!(cfg.matches_skip("nano"));
    assert!(!cfg.matches_skip("nano-extra"));
    assert!(cfg.matches_prefer("nano"));
    assert!(cfg.matches_inst("kernel"));
    assert_eq!(cfg.skip_patterns().len(), 3);

    let dumped = cfg.to_config_string();
    assert!(dumped.contains("Core http://mirror/x86_64/2016.1/"));
    assert!(dumped.contains("downloader: curl"));
    assert!(dumped.contains("update"));
}

#[test]
fn missing_config_uses_defaults() {
    let dir = TempDir::new("missing");
    let config = dir.path().join("absent.cfg");
    let skip = dir.write("skip.list", "");
    let prefer = dir.write("prefer.list", "");
    let inst = dir.write("inst.list", "");

    let cfg = AppConfig::load(load_options(config, skip, prefer, inst)).expect("load");

    assert!(cfg.media().is_empty());
    assert_eq!(cfg.global("downloader"), None);
    assert!(cfg.warnings().iter().any(|w| w.contains("not found")));
}

#[test]
fn reads_config_d_fragments() {
    let dir = TempDir::new("fragments");
    let config = dir.write(
        "urpmi.cfg",
        "{\n  downloader: curl\n}\nCore http://a/ {\n}\n",
    );
    dir.write(
        "urpmicfg.d/10-extra.cfg",
        "Extra http://b/ {\n  update\n}\n",
    );
    let skip = dir.write("skip.list", "");
    let prefer = dir.write("prefer.list", "");
    let inst = dir.write("inst.list", "");

    let mut options = load_options(config, skip, prefer, inst);
    options.read_config_d = true;
    let cfg = AppConfig::load(options).expect("load");

    let names: Vec<&str> = cfg.media().iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Core", "Extra"]);
    assert!(cfg.media()[1].update);
}

#[test]
fn duplicate_media_in_fragment_is_an_error() {
    let dir = TempDir::new("duplicate-fragment");
    let config = dir.write("urpmi.cfg", "Core http://a/ {\n}\n");
    dir.write("urpmicfg.d/10-extra.cfg", "Core http://b/ {\n}\n");
    let skip = dir.write("skip.list", "");
    let prefer = dir.write("prefer.list", "");
    let inst = dir.write("inst.list", "");

    let mut options = load_options(config, skip, prefer, inst);
    options.read_config_d = true;
    let err = AppConfig::load(options).expect_err("duplicate must fail");
    assert!(err.to_string().contains("defined twice"));
}

#[test]
fn root_redirects_default_paths() {
    let dir = TempDir::new("root");
    dir.write(
        "etc/urpmi/urpmi.cfg",
        "{\n  downloader: wget\n}\nCore http://a/ {\n}\n",
    );
    dir.write("etc/urpmi/skip.list", "/^kvrt/\n");

    let cfg = AppConfig::load(LoadOptions {
        root: Some(dir.path().to_path_buf()),
        substitutions: Some(substitutions()),
        read_config_d: false,
        ..LoadOptions::default()
    })
    .expect("load");

    assert_eq!(cfg.global("downloader"), Some("wget"));
    assert!(cfg.matches_skip("kvrt-1-1"));
    assert_eq!(cfg.rpmdb_path(), dir.path().join("var/lib/rpm"));
    assert_eq!(cfg.root(), Some(dir.path()));
}

#[test]
fn invalid_regex_in_list_is_reported() {
    let dir = TempDir::new("bad-regex");
    let config = dir.write("urpmi.cfg", "{\n}\n");
    let skip = dir.write("skip.list", "/[unterminated/\n");
    let prefer = dir.write("prefer.list", "");
    let inst = dir.write("inst.list", "");

    let err = AppConfig::load(load_options(config, skip, prefer, inst)).expect_err("must fail");
    assert!(err.to_string().contains("invalid pattern"));
}

#[test]
fn unknown_config_line_is_a_warning() {
    let dir = TempDir::new("warning");
    let config = dir.write("urpmi.cfg", "Core http://a/ {\n  what is this\n}\n");
    let skip = dir.write("skip.list", "");
    let prefer = dir.write("prefer.list", "");
    let inst = dir.write("inst.list", "");

    let cfg = AppConfig::load(load_options(config, skip, prefer, inst)).expect("load");
    assert!(cfg.warnings().iter().any(|w| w.contains("unknown line")));
}
