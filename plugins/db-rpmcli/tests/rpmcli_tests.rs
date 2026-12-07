use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use urpm_api::{DbMode, RpmDb};
use urpm_db_rpmcli::RpmCliDb;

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
            "urpm-db-rpmcli-{tag}-{}-{nanos}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fake_rpm(dir: &Path, body: &str) -> PathBuf {
    use std::io::Write;

    let path = dir.join("rpm");
    let mut file = fs::File::create(&path).expect("create fake rpm");
    file.write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
        .expect("write fake rpm");
    file.sync_all().expect("sync fake rpm");
    drop(file);
    let mut permissions = fs::metadata(&path).expect("stat").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod");
    // Avoid a transient ETXTBSY when several tests create and execute
    // separate scripts in parallel.
    std::thread::sleep(std::time::Duration::from_millis(20));
    path
}

fn standard_body() -> &'static str {
    r#"printf '%s\n' "$*" >> "$0.args"
file=0
for a in "$@"; do
  if [ "$a" = "-f" ]; then file=1; fi
done
if [ "$file" = "1" ]; then
  case "$*" in
    *"/no-such"*) exit 1 ;;
  esac
  printf 'bash\t0\t5.1\t1\tx86_64\t123\t1700000000\tROSA\trosa2016.1\tbash,\t0,\t,\tbash,\t8,\t5.1-1,\t2016.1\n'
  exit 0
fi
printf 'bash\t0\t5.1\t1\tx86_64\t123\t1700000000\tROSA\trosa2016.1\tbash,\t0,\t,\tbash,\t8,\t5.1-1,\t2016.1\n'
printf 'nano\t(none)\t7.2\t1\tx86_64\t456\t1700000001\t(none)\t(none)\tlibc,\t8,\t2.0-1,\tnano,\t8,\t7.2-1,\t2016.1\n'"#
}

fn args_log(rpm: &Path) -> String {
    fs::read_to_string(format!("{}.args", rpm.display())).expect("read args log")
}

#[test]
fn reads_installed_packages() {
    let dir = TempDir::new("read");
    let rpm = fake_rpm(dir.path(), standard_body());
    let db = RpmCliDb::new().with_binary(rpm.clone());

    let conn = db
        .open(Path::new("/var/lib/rpm"), DbMode::ReadOnly)
        .expect("open");

    let mut names = Vec::new();
    conn.iter_installed(&mut |package| names.push(package.nevra.name.clone()))
        .expect("iterate");
    assert_eq!(names, ["bash", "nano"]);

    let bash = conn.find_by_name("bash").expect("find bash");
    assert_eq!(bash.len(), 1);
    assert_eq!(bash[0].nevra.evr.version, "5.1");
    assert_eq!(bash[0].size, 123);
    assert_eq!(bash[0].vendor.as_deref(), Some("ROSA"));
    assert_eq!(bash[0].disttag.as_deref(), Some("rosa2016.1"));
    assert_eq!(bash[0].requires[0].name, "bash");
    assert_eq!(bash[0].provides[0].name, "bash");
    assert_eq!(bash[0].distepoch.as_deref(), Some("2016.1"));

    assert!(conn
        .find_by_nevra("bash-5.1-1.x86_64")
        .expect("find nevra")
        .is_some());
    assert!(conn
        .find_by_nevra("bash-0:5.1-1.x86_64")
        .expect("find nevra with epoch")
        .is_some());

    let nano = conn.find_by_name("nano").expect("find nano");
    assert_eq!(nano[0].nevra.evr.epoch, 0);
    assert_eq!(nano[0].vendor, None);
    assert_eq!(nano[0].disttag, None);
    assert!(!conn.is_writable());
}

#[test]
fn finds_file_providers() {
    let dir = TempDir::new("providers");
    let rpm = fake_rpm(dir.path(), standard_body());
    let db = RpmCliDb::new().with_binary(rpm);

    let conn = db
        .open(Path::new("/var/lib/rpm"), DbMode::ReadOnly)
        .expect("open");
    let providers = conn.file_providers("/usr/bin/bash").expect("providers");
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].nevra.name, "bash");

    assert!(conn
        .file_providers("/no-such-file")
        .expect("missing provider")
        .is_empty());
}

#[test]
fn reports_read_only_mode() {
    let dir = TempDir::new("readonly");
    let rpm = fake_rpm(dir.path(), standard_body());
    let db = RpmCliDb::new().with_binary(rpm);

    let err = db
        .open(Path::new("/var/lib/rpm"), DbMode::ReadWrite)
        .err()
        .expect("must fail");
    assert!(err.to_string().contains("read-only"));
}

#[test]
fn passes_custom_dbpath() {
    let dir = TempDir::new("dbpath");
    let rpm = fake_rpm(dir.path(), standard_body());
    let db = RpmCliDb::new().with_binary(rpm.clone());

    db.open(Path::new("/custom/rpmdb"), DbMode::ReadOnly)
        .expect("open");

    let args = args_log(&rpm);
    assert!(args.contains("--dbpath /custom/rpmdb"), "{args}");
}

#[test]
fn passes_root() {
    let dir = TempDir::new("root");
    let rpm = fake_rpm(dir.path(), standard_body());
    let db = RpmCliDb::new()
        .with_binary(rpm.clone())
        .with_root("/mnt/sysimage");

    db.open(Path::new("/var/lib/rpm"), DbMode::ReadOnly)
        .expect("open");

    let args = args_log(&rpm);
    assert!(args.contains("--root /mnt/sysimage"), "{args}");
    assert!(!args.contains("--dbpath"), "{args}");
}

#[test]
fn rejects_malformed_rpm_output() {
    let dir = TempDir::new("malformed");
    let rpm = fake_rpm(dir.path(), "printf 'broken\\n'");
    let db = RpmCliDb::new().with_binary(rpm);

    let err = db
        .open(Path::new("/var/lib/rpm"), DbMode::ReadOnly)
        .err()
        .expect("must fail");
    assert!(err.to_string().contains("unexpected rpm query output"));
}

#[test]
fn reports_missing_rpm_binary() {
    let db = RpmCliDb::new().with_binary("/nonexistent/rpm-for-test");

    let err = db
        .open(Path::new("/var/lib/rpm"), DbMode::ReadOnly)
        .err()
        .expect("must fail");
    assert!(err.to_string().contains("failed to run"));
}
