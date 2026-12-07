use anyhow::{bail, Result};

#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)]
pub fn run(
    packages: &[String],
    test: bool,
    auto: bool,
    synthesis_dir: &str,
    debug: bool,
    update: bool,
    media: Option<String>,
    excludemedia: Option<String>,
    searchmedia: Option<String>,
    sortmedia: Option<String>,
    ignorearch: bool,
    verbose: bool,
    auto_update: bool,
    no_suggests: bool,
    force: bool,
    allow_force: bool,
    allow_nodeps: bool,
    replacepkgs: bool,
    replacefiles: bool,
    oldpackage: bool,
    keep: bool,
    downgrade: bool,
    excludedocs: bool,
    noscripts: bool,
    strict_arch: bool,
    no_verify_rpm: bool,
    verify_rpm: bool,
    limit_rate: Option<String>,
    proxy: Option<String>,
    proxy_user: Option<String>,
    wget: bool,
    curl: bool,
    prozilla: bool,
    resume: bool,
    retry: Option<u32>,
    excludepath: Option<String>,
    no_auto_req: bool,
    root: Option<String>,
    urpmi_root: Option<String>,
    env: Option<String>,
    synthesis: Option<String>,
    parallel: Option<String>,
    split_length: Option<u32>,
    split_level: Option<u32>,
    skip: Option<String>,
    prefer: Option<String>,
    no_install: bool,
    no_uninstall: bool,
    justdb: bool,
    noclean: bool,
    auto_req: bool,
    force_req_update: bool,
    more_choices: bool,
    nolock: bool,
    wait_lock: bool,
    _bug: Option<String>,
    _buildrequires: bool,
    _clean: bool,
    install_src: bool,
    _sourcerpm: Option<String>,
    _source: Option<String>,
    use_distrib: Option<String>,
    config_path: Option<&str>,
    tx_backend: &str,
) -> Result<()> {
    let native_supported = !install_src
        && !_buildrequires
        && _sourcerpm.is_none()
        && _source.is_none()
        && !no_install
        && !no_uninstall
        && !update
        && env.is_none()
        && synthesis.is_none()
        && parallel.is_none()
        && use_distrib.is_none()
        && excludemedia.is_none()
        && searchmedia.is_none()
        && sortmedia.is_none();

    if !native_supported {
        bail!("this option combination is not implemented by the native backend yet");
    }

    crate::commands::install_native::run(crate::commands::install_native::NativeOptions {
        config_path,
        packages,
        auto,
        auto_update,
        media: media.as_deref(),
        skip: skip.as_deref(),
        prefer: prefer.as_deref(),
        allow_nodeps,
        strict_arch,
        downgrade,
        keep,
        root: root.as_deref().or(urpmi_root.as_deref()),
        test,
        replace_pkgs: replacepkgs,
        replace_files: replacefiles,
        old_package: oldpackage,
        exclude_docs: excludedocs,
        no_scripts: noscripts,
        just_db: justdb,
        no_clean: noclean,
        no_verify_rpm,
        nolock,
        wait_lock,
        tx_backend,
    })
}
