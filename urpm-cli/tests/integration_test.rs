#[cfg(feature = "integration")]
mod integration {
    use std::path::Path;
    use std::process::Command;

    const TEST_DB: &str = "/tmp/test_rpmdb";

    fn setup_test_db() {
        if !Path::new(TEST_DB).exists() {
            std::fs::create_dir_all(TEST_DB).expect("Failed to create test rpmdb directory");
        }
    }

    #[test]
    fn test_query_installed_empty() {
        setup_test_db();
        let output = Command::new(env!("CARGO_BIN_EXE_urpm-ng"))
            .args(["--config", "/dev/null", "query", "--list"])
            .env("RPMDBPATH", TEST_DB)
            .output()
            .expect("failed to run urpm-ng");
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        // Freshly created database must be empty.
        assert!(
            stdout.trim().is_empty(),
            "Expected empty output, got: {}",
            stdout
        );
    }

    #[test]
    fn test_install_test_mode() {
        setup_test_db();
        let output = Command::new(env!("CARGO_BIN_EXE_urpm-ng"))
            .args(["--config", "/dev/null", "install", "--test", "nonexistent"])
            .env("RPMDBPATH", TEST_DB)
            .output()
            .expect("failed to run urpm-ng");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // Must report a missing package.
        assert!(
            combined.contains("не найдено")
                || combined.contains("error")
                || !output.status.success(),
            "Expected error about missing package, got: {}",
            combined
        );
    }
}
