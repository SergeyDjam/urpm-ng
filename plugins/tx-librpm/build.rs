use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=src/librpm_shim.c");
    println!("cargo:rustc-check-cfg=cfg(tx_librpm)");

    // All of these are needed by the shim. A partially installed rpm-devel
    // package must not break the whole workspace build.
    let headers = [
        "/usr/include/rpm/rpmcli.h",
        "/usr/include/rpm/rpmts.h",
        "/usr/include/rpm/rpmdb.h",
        "/usr/include/rpm/rpmcb.h",
        "/usr/include/rpm/rpmio.h",
        "/usr/include/rpm/pkgio.h",
    ];

    for header in headers {
        println!("cargo:rerun-if-changed={header}");
        if !Path::new(header).is_file() {
            println!("cargo:warning=librpm header {header} not found; tx-librpm will be a stub");
            return;
        }
    }

    let mut build = cc::Build::new();
    build.file("src/librpm_shim.c");
    // rpm5's public headers include internal headers by bare name
    // (`#include <rpmmacro.h>`), so both roots are needed.
    build.include("/usr/include");
    build.include("/usr/include/rpm");
    build.compile("urpm_librpm_shim");

    println!("cargo:rustc-link-lib=dylib=rpm");
    println!("cargo:rustc-link-lib=dylib=rpmio");
    println!("cargo:rustc-link-lib=dylib=rpmdb");
    println!("cargo:rustc-link-lib=dylib=rpmmisc");
    println!("cargo:rustc-cfg=tx_librpm");
}
