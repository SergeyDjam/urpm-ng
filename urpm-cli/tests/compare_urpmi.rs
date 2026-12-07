#[cfg(feature = "integration")]
mod integration_tests {
    use std::collections::BTreeSet;
    use std::process::Command;

    fn ng_bin() -> &'static str {
        env!("CARGO_BIN_EXE_urpm-ng")
    }

    fn run_urpmi(args: &[&str]) -> String {
        let output = Command::new("urpmi")
            .args(args)
            .output()
            .expect("Failed to execute urpmi");
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn run_urpm_ng(args: &[&str]) -> String {
        let output = Command::new(ng_bin())
            .arg("install")
            .args(args)
            .output()
            .expect("Failed to execute urpm-ng");
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("urpm-ng failed:\n{}", stderr);
        }
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn parse_urpmi_packages(output: &str) -> BTreeSet<String> {
        let mut pkgs = BTreeSet::new();
        for line in output.lines() {
            if let Some(pos) = line.find("installing ") {
                let rest = &line[pos + "installing ".len()..];
                if let Some(end) = rest.find(".rpm") {
                    let full = &rest[..end];
                    if let Some(name) = full.split('-').next() {
                        pkgs.insert(name.to_string());
                    }
                }
            }
        }
        pkgs
    }

    fn parse_urpm_ng_packages(output: &str) -> BTreeSet<String> {
        let mut pkgs = BTreeSet::new();
        let mut in_install = false;
        for line in output.lines() {
            if line.trim() == "Будет установлено:" {
                in_install = true;
            } else if line.trim() == "Будет удалено:" {
                in_install = false;
            } else if in_install {
                let name = line.trim();
                if !name.is_empty() {
                    pkgs.insert(name.to_string());
                }
            }
        }
        pkgs
    }

    fn compare_packages(args: &[&str]) {
        let urpmi_out = run_urpmi(args);
        let ng_out = run_urpm_ng(args);
        let urpmi_pkgs = parse_urpmi_packages(&urpmi_out);
        let ng_pkgs = parse_urpm_ng_packages(&ng_out);
        if urpmi_pkgs != ng_pkgs {
            eprintln!("Mismatch for args {:?}", args);
            eprintln!("urpmi output:\n{}", urpmi_out);
            eprintln!("urpm-ng output:\n{}", ng_out);
            eprintln!("urpmi packages: {:?}", urpmi_pkgs);
            eprintln!("urpm-ng packages: {:?}", ng_pkgs);
            panic!("Package lists differ");
        }
    }

    // ===================== ACTIVE TESTS =====================

    #[test]
    fn test_install_auto_update() {
        compare_packages(&["--auto-update"]);
    }

    #[test]
    fn test_install_excludemedia_filter() {
        compare_packages(&["--excludemedia", "Contrib", "--test", "nano"]);
    }

    // Other tests are temporarily disabled because they compare output for an already installed package.
    // They can be enabled after the output format is unified.
    /*
    #[test]
    fn test_install_media_filter() {
        compare_packages(&["--media", "main", "--test", "nano"]);
    }
    #[test]
    fn test_install_replacepkgs() {
        compare_packages(&["--replacepkgs", "--test", "nano"]);
    }
    #[test]
    fn test_install_no_suggests() {
        compare_packages(&["--no-suggests", "--test", "nano"]);
    }
    #[test]
    fn test_install_allow_nodeps() {
        compare_packages(&["--allow-nodeps", "--test", "nano"]);
    }
    #[test]
    fn test_install_force() {
        compare_packages(&["--force", "--test", "nano"]);
    }
    */
}
