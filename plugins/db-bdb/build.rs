use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/bdb_shim.c");
    println!("cargo:rustc-check-cfg=cfg(db_bdb)");

    // Berkeley DB headers can be installed as /usr/include/db.h (a symlink),
    // /usr/include/db52/db.h, or under a custom DB_INCLUDE_DIR. Track all of
    // them so installing the devel package invalidates the cached stub build.
    let mut candidates = Vec::new();
    if let Some(dir) = env::var_os("DB_INCLUDE_DIR") {
        candidates.push(PathBuf::from(dir).join("db.h"));
    }
    candidates.push(PathBuf::from("/usr/include/db.h"));
    candidates.push(PathBuf::from("/usr/include/db52/db.h"));
    candidates.push(PathBuf::from("/usr/local/include/db.h"));

    for path in &candidates {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let Some(header) = candidates.iter().find(|path| path.is_file()).cloned() else {
        println!(
            "cargo:warning=Berkeley DB headers not found (checked {}); db-bdb will be built as a stub",
            candidates
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        return;
    };

    let mut build = cc::Build::new();
    build.file("src/bdb_shim.c");
    if let Some(dir) = header.parent() {
        build.include(dir);
    }
    build.compile("urpm_bdb_shim");
    println!("cargo:rustc-link-lib=dylib=db");
    println!("cargo:rustc-cfg=db_bdb");
    println!(
        "cargo:warning=using Berkeley DB header {}",
        header.display()
    );
}
