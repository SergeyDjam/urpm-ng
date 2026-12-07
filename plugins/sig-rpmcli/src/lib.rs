//! Signature verification through `rpm --checksig`.
//!
//! The verifier relies on the RPM keyring. It is a transitional adapter until
//! a gpgme-backed implementation is available.

use std::path::{Path, PathBuf};
use std::process::Command;

use urpm_api::{Result, SignatureReport, SignatureVerifier, UrpmError};

#[derive(Debug, Clone)]
pub struct RpmCliVerifier {
    binary: PathBuf,
    root: Option<PathBuf>,
}

impl Default for RpmCliVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl RpmCliVerifier {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("rpm"),
            root: None,
        }
    }

    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }
}

impl SignatureVerifier for RpmCliVerifier {
    fn verify(&self, path: &Path, key_ids: &[String]) -> Result<SignatureReport> {
        let mut command = Command::new(&self.binary);
        if let Some(root) = &self.root {
            command.arg("--root").arg(root);
        }
        command.arg("--checksig").arg(path);

        let output = command.output().map_err(|err| {
            UrpmError::Signature(format!("failed to run {}: {err}", self.binary.display()))
        })?;

        let details = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() {
            return Err(UrpmError::Signature(format!(
                "signature check failed for {}: {}",
                path.display(),
                details.trim()
            )));
        }

        Ok(SignatureReport {
            path: path.to_path_buf(),
            key_ids: key_ids.to_vec(),
            details: details.trim().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "urpm-sig-rpmcli-{tag}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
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

    fn fake_rpm(dir: &Path, exit: i32) -> PathBuf {
        let path = dir.join("rpm");
        fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$0.args\"\nexit {exit}\n"),
        )
        .unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        path
    }

    #[test]
    fn accepts_signed_package() {
        let dir = TempDir::new("ok");
        let rpm = fake_rpm(dir.path(), 0);
        let package = dir.path().join("pkg.rpm");
        fs::write(&package, b"").unwrap();
        let verifier = RpmCliVerifier::new()
            .with_binary(rpm.clone())
            .with_root("/mnt/root");
        let report = verifier.verify(&package, &["key1".to_string()]).unwrap();
        assert_eq!(report.key_ids, ["key1"]);
        let args = fs::read_to_string(format!("{}.args", rpm.display())).unwrap();
        assert!(args.contains("--root /mnt/root --checksig"));
    }

    #[test]
    fn rejects_bad_signature() {
        let dir = TempDir::new("bad");
        let rpm = fake_rpm(dir.path(), 1);
        let package = dir.path().join("pkg.rpm");
        fs::write(&package, b"").unwrap();
        let verifier = RpmCliVerifier::new().with_binary(rpm);
        assert!(verifier.verify(&package, &[]).is_err());
    }
}
