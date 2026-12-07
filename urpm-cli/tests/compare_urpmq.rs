#[cfg(feature = "integration")]
mod integration_tests {
    use std::process::Command;

    fn ng_bin() -> &'static str {
        env!("CARGO_BIN_EXE_urpm-ng")
    }

    fn run_urpmq(args: &[&str]) -> String {
        let output = Command::new("urpmq")
            .args(args)
            .output()
            .expect("Failed to execute urpmq");
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn run_urpm_ng(args: &[&str]) -> String {
        let output = Command::new(ng_bin())
            .arg("query")
            .args(args)
            .output()
            .expect("Failed to execute urpm-ng");
        eprintln!(
            "[DEBUG] urpm-ng stdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        eprintln!(
            "[DEBUG] urpm-ng stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("urpm-ng failed:\n{}", stderr);
        }
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn normalize(output: &str) -> Vec<&str> {
        let mut lines: Vec<&str> = output
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        lines.sort();
        lines
    }

    fn compare(args: &[&str]) {
        let urpmq_out = run_urpmq(args);
        let ng_out = run_urpm_ng(args);
        let urpmq_lines = normalize(&urpmq_out);
        let ng_lines = normalize(&ng_out);
        if urpmq_lines != ng_lines {
            eprintln!("Mismatch for args {:?}", args);
            eprintln!("urpmq output:\n{}", urpmq_out);
            eprintln!("urpm-ng output:\n{}", ng_out);
            eprintln!("urpmq lines: {:?}", urpmq_lines);
            eprintln!("urpm-ng lines: {:?}", ng_lines);
            panic!("Outputs differ");
        }
    }

    // ===================== ACTIVE TESTS =====================

    #[test]
    fn test_list_media() {
        compare(&["--list-media"]);
    }

    #[test]
    fn test_list_url() {
        compare(&["--list-url"]);
    }

    #[test]
    fn test_dump_config() {
        compare(&["--dump-config"]);
    }

    #[test]
    fn test_auto_select() {
        compare(&["--auto-select"]);
    }

    #[test]
    fn test_query_nano_all() {
        compare(&["-a", "nano"]);
    }

    #[test]
    fn test_query_nano_full_all() {
        compare(&["-af", "nano"]);
    }

    #[test]
    fn test_query_src_nano() {
        compare(&["-s", "nano"]);
    }

    #[test]
    fn test_update_nano() {
        compare(&["--update", "-a", "nano"]);
    }

    #[test]
    fn test_media_filter_main() {
        compare(&["--media", "main", "-a", "nano"]);
    }

    #[test]
    fn test_excludemedia_filter() {
        compare(&["--excludemedia", "Contrib", "-a", "nano"]);
    }

    #[test]
    fn test_searchmedia_filter_main() {
        compare(&["--searchmedia", "main", "-a", "nano"]);
    }

    #[test]
    fn test_ignorearch() {
        compare(&["--ignorearch", "-a", "nano"]);
    }

    #[test]
    fn test_media_main_af_nano() {
        compare(&["--media", "main", "-af", "nano"]);
    }

    #[test]
    fn test_media_main_a_nano() {
        compare(&["--media", "main", "-a", "nano"]);
    }

    #[test]
    fn test_media_tmp_af_nano() {
        compare(&["--media", "tmp", "-af", "nano"]);
    }

    #[test]
    fn test_media_main_tmp_af_nano() {
        compare(&["--media", "main,tmp", "-af", "nano"]);
    }

    #[test]
    fn test_media_main_update_a_nano() {
        compare(&["--update", "--media", "main", "-a", "nano"]);
    }
}
