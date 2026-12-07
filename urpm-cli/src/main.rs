use anyhow::Result;
use clap::Parser;

mod commands;

#[derive(Parser)]
#[command(
    name = "urpm-ng",
    version,
    about = "Next-gen urpmi toolset",
    long_about = "Native urpmi-compatible package manager for ROSA/rpm5"
)]
struct Cli {
    #[arg(long, global = true, help = "Включить отладочный вывод")]
    debug: bool,

    #[arg(long, global = true, help = "Путь к urpmi.cfg")]
    config: Option<String>,

    #[arg(
        long = "rpmdb-backend",
        global = true,
        default_value = "rpmcli",
        help = "Бэкенд RPMDB: rpmcli или bdb"
    )]
    rpmdb_backend: String,

    #[arg(
        long = "tx-backend",
        global = true,
        default_value = "auto",
        value_parser = ["auto", "rpmcli", "librpm"],
        help = "Бэкенд транзакций: auto, rpmcli или librpm"
    )]
    tx_backend: String,

    #[command(subcommand)]
    command: Commands,
}

// Clap subcommand tree; size is not performance-critical and boxing every
// optional flag would obscure the CLI contract.
#[allow(clippy::large_enum_variant)]
#[derive(clap::Subcommand)]
enum Commands {
    Install {
        packages: Vec<String>,
        #[arg(short, long)]
        test: bool,
        #[arg(short, long)]
        auto: bool,
        #[arg(long)]
        update: bool,
        #[arg(long)]
        media: Option<String>,
        #[arg(long)]
        excludemedia: Option<String>,
        #[arg(long)]
        searchmedia: Option<String>,
        #[arg(long)]
        sortmedia: Option<String>,
        #[arg(long)]
        ignorearch: bool,
        #[arg(short = 'v', long)]
        verbose: bool,
        #[arg(long = "auto-update")]
        auto_update: bool,
        #[arg(long = "no-suggests")]
        no_suggests: bool,
        #[arg(long = "force")]
        force: bool,
        #[arg(long = "allow-force")]
        allow_force: bool,
        #[arg(long = "allow-nodeps")]
        allow_nodeps: bool,
        #[arg(long = "replacepkgs")]
        replacepkgs: bool,
        #[arg(long = "replacefiles")]
        replacefiles: bool,
        #[arg(long = "oldpackage")]
        oldpackage: bool,
        #[arg(long = "keep")]
        keep: bool,
        #[arg(long = "downgrade")]
        downgrade: bool,
        #[arg(long = "excludedocs")]
        excludedocs: bool,
        #[arg(long = "noscripts")]
        noscripts: bool,
        #[arg(long = "strict-arch")]
        strict_arch: bool,
        #[arg(long = "no-verify-rpm")]
        no_verify_rpm: bool,
        #[arg(long = "verify-rpm")]
        verify_rpm: bool,
        #[arg(long = "limit-rate")]
        limit_rate: Option<String>,
        #[arg(long = "proxy")]
        proxy: Option<String>,
        #[arg(long = "proxy-user")]
        proxy_user: Option<String>,
        #[arg(long = "wget")]
        wget: bool,
        #[arg(long = "curl")]
        curl: bool,
        #[arg(long = "prozilla")]
        prozilla: bool,
        #[arg(long = "resume")]
        resume: bool,
        #[arg(long = "retry")]
        retry: Option<u32>,
        #[arg(long = "excludepath")]
        excludepath: Option<String>,
        #[arg(long = "no-auto-req")]
        no_auto_req: bool,
        #[arg(long = "root")]
        root: Option<String>,
        #[arg(long = "urpmi-root")]
        urpmi_root: Option<String>,
        #[arg(long = "env")]
        env: Option<String>,
        #[arg(long = "synthesis")]
        synthesis: Option<String>,
        #[arg(long = "parallel")]
        parallel: Option<String>,
        #[arg(long = "split-length")]
        split_length: Option<u32>,
        #[arg(long = "split-level")]
        split_level: Option<u32>,
        #[arg(long = "skip")]
        skip: Option<String>,
        #[arg(long = "prefer")]
        prefer: Option<String>,
        #[arg(long = "no-install")]
        no_install: bool,
        #[arg(long = "no-uninstall")]
        no_uninstall: bool,
        #[arg(long = "justdb")]
        justdb: bool,
        #[arg(long = "noclean")]
        noclean: bool,
        #[arg(long = "auto-req")]
        auto_req: bool,
        #[arg(long = "force-req-update")]
        force_req_update: bool,
        #[arg(long = "more-choices")]
        more_choices: bool,
        #[arg(long = "nolock")]
        nolock: bool,
        #[arg(long = "wait-lock")]
        wait_lock: bool,
        #[arg(long = "bug")]
        bug: Option<String>,
        #[arg(long = "buildrequires")]
        buildrequires: bool,
        #[arg(long = "clean")]
        clean: bool,
        #[arg(long = "install-src")]
        install_src: bool,
        #[arg(long = "sourcerpm")]
        sourcerpm: Option<String>,
        #[arg(long = "source")]
        source: Option<String>,
        #[arg(long = "use-distrib")]
        use_distrib: Option<String>,
    },
    Remove {
        packages: Vec<String>,
        #[arg(short, long)]
        test: bool,
        #[arg(short, long)]
        force: bool,
        #[arg(short, long)]
        auto: bool,
        #[arg(long)]
        root: Option<String>,
        #[arg(long = "urpmi-root")]
        urpmi_root: Option<String>,
        #[arg(long)]
        justdb: bool,
        #[arg(long = "noscripts")]
        noscripts: bool,
    },
    Query {
        name: Option<String>,
        #[arg(long = "list")]
        list: bool,
        #[arg(long = "requires")]
        requires: bool,
        #[arg(long = "provides")]
        provides: bool,
        #[arg(short = 'y', long = "fuzzy")]
        fuzzy: bool,
        #[arg(short = 'f')]
        full: bool,
        #[arg(short = 'l', long = "files")]
        files: bool,
        #[arg(short = 'a', long = "all")]
        all: bool,
        #[arg(long = "update")]
        update: bool,
        #[arg(long = "media")]
        media: Option<String>,
        #[arg(long = "excludemedia")]
        excludemedia: Option<String>,
        #[arg(long = "searchmedia")]
        searchmedia: Option<String>,
        #[arg(long = "sortmedia")]
        sortmedia: Option<String>,
        #[arg(long = "ignorearch")]
        ignorearch: bool,
        #[arg(short = 'S', long = "summary")]
        summary: bool,
        #[arg(long = "conflicts")]
        conflicts: bool,
        #[arg(long = "obsoletes")]
        obsoletes: bool,
        #[arg(long = "suggests")]
        suggests: bool,
        #[arg(short = 'p', long = "whatprovides")]
        whatprovides: bool,
        #[arg(long = "whatrequires")]
        whatrequires: bool,
        #[arg(long = "whatrequires-recursive")]
        whatrequires_recursive: bool,
        #[arg(short = 's', long = "src")]
        src: bool,
        #[arg(long = "changelog")]
        changelog: bool,
        #[arg(long = "sourcerpm")]
        sourcerpm: bool,
        #[arg(long = "auto-orphans")]
        auto_orphans: bool,
        #[arg(long = "auto-select")]
        auto_select: bool,
        #[arg(long = "not-available")]
        not_available: bool,
        #[arg(long = "list-media")]
        list_media: bool,
        #[arg(long = "list-url")]
        list_url: bool,
        #[arg(long = "dump-config")]
        dump_config: bool,
        #[arg(long = "env")]
        env: Option<String>,
        #[arg(long = "root")]
        root: Option<String>,
        #[arg(long = "urpmi-root")]
        urpmi_root: Option<String>,
        #[arg(long = "quiet")]
        quiet: bool,
        #[arg(short = 'v', long = "verbose")]
        verbose: bool,
    },
    FileSearch {
        pattern: String,
        #[arg(short = 'i')]
        ignore_case: bool,
        #[arg(short = 'l', long = "literal")]
        literal: bool,
        #[arg(short = 'F', long = "separator", default_value = ":")]
        separator: String,
    },
    Media {
        #[command(subcommand)]
        action: MediaAction,
    },
}

#[derive(clap::Subcommand)]
enum MediaAction {
    Add { name: String, url: String },
    Remove { name: String },
    Update,
    List,
}

fn main() -> Result<()> {
    env_logger::init();
    let cli = Cli::parse_from(normalized_args());
    let config_path = cli.config.clone();

    let synthesis_dir =
        std::env::var("URPMI_ROOT").unwrap_or_else(|_| "/var/lib/urpmi".to_string());

    match cli.command {
        Commands::Install {
            packages,
            test,
            auto,
            update,
            media,
            excludemedia,
            searchmedia,
            sortmedia,
            ignorearch,
            verbose,
            auto_update,
            no_suggests,
            force,
            allow_force,
            allow_nodeps,
            replacepkgs,
            replacefiles,
            oldpackage,
            keep,
            downgrade,
            excludedocs,
            noscripts,
            strict_arch,
            no_verify_rpm,
            verify_rpm,
            limit_rate,
            proxy,
            proxy_user,
            wget,
            curl,
            prozilla,
            resume,
            retry,
            excludepath,
            no_auto_req,
            root,
            urpmi_root,
            env,
            synthesis,
            parallel,
            split_length,
            split_level,
            skip,
            prefer,
            no_install,
            no_uninstall,
            justdb,
            noclean,
            auto_req,
            force_req_update,
            more_choices,
            nolock,
            wait_lock,
            bug,
            buildrequires,
            clean,
            install_src,
            sourcerpm,
            source,
            use_distrib,
        } => {
            let packages_to_install = packages;

            commands::install::run(
                &packages_to_install,
                test,
                auto,
                &synthesis_dir,
                cli.debug,
                update,
                media,
                excludemedia,
                searchmedia,
                sortmedia,
                ignorearch,
                verbose,
                auto_update,
                no_suggests,
                force,
                allow_force,
                allow_nodeps,
                replacepkgs,
                replacefiles,
                oldpackage,
                keep,
                downgrade,
                excludedocs,
                noscripts,
                strict_arch,
                no_verify_rpm,
                verify_rpm,
                limit_rate,
                proxy,
                proxy_user,
                wget,
                curl,
                prozilla,
                resume,
                retry,
                excludepath,
                no_auto_req,
                root,
                urpmi_root,
                env,
                synthesis,
                parallel,
                split_length,
                split_level,
                skip,
                prefer,
                no_install,
                no_uninstall,
                justdb,
                noclean,
                auto_req,
                force_req_update,
                more_choices,
                nolock,
                wait_lock,
                bug,
                buildrequires,
                clean,
                install_src,
                sourcerpm,
                source,
                use_distrib,
                config_path.as_deref(),
                &cli.tx_backend,
            )?;
        }
        Commands::Remove {
            packages,
            test,
            force,
            auto,
            root,
            urpmi_root,
            justdb,
            noscripts,
        } => {
            commands::remove::run(
                &packages,
                test,
                force,
                auto,
                root.as_deref().or(urpmi_root.as_deref()),
                justdb,
                noscripts,
                config_path.as_deref(),
                &cli.tx_backend,
            )?;
        }
        Commands::Query {
            name,
            list,
            requires,
            provides,
            fuzzy,
            full,
            files,
            all,
            update,
            media,
            excludemedia,
            searchmedia,
            sortmedia,
            ignorearch,
            summary,
            conflicts,
            obsoletes,
            suggests,
            whatprovides,
            whatrequires,
            whatrequires_recursive,
            src,
            changelog,
            sourcerpm,
            auto_orphans,
            auto_select,
            not_available,
            list_media,
            list_url,
            dump_config,
            env,
            root,
            urpmi_root,
            quiet,
            verbose,
        } => {
            commands::query::run(
                name,
                &cli.rpmdb_backend,
                list,
                requires,
                provides,
                fuzzy,
                full,
                files,
                &synthesis_dir,
                all,
                cli.debug,
                update,
                media,
                excludemedia,
                searchmedia,
                sortmedia,
                ignorearch,
                summary,
                conflicts,
                obsoletes,
                suggests,
                whatprovides,
                whatrequires,
                whatrequires_recursive,
                src,
                changelog,
                sourcerpm,
                auto_orphans,
                auto_select,
                not_available,
                list_media,
                list_url,
                dump_config,
                env,
                root,
                urpmi_root,
                quiet,
                verbose,
                config_path.as_deref(),
            )?;
        }
        Commands::FileSearch {
            pattern,
            ignore_case,
            literal,
            separator,
        } => {
            commands::file_search::run(
                &pattern,
                &synthesis_dir,
                config_path.as_deref(),
                commands::file_search::SearchOptions {
                    ignore_case,
                    literal,
                    separator,
                },
            )?;
        }
        Commands::Media { action } => {
            commands::media::run(action, config_path.as_deref())?;
        }
    }
    Ok(())
}

fn normalized_args() -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() < 2 {
        return args;
    }

    let known = ["install", "remove", "query", "file-search", "media", "help"];
    let mut index = 1;
    while index < args.len() {
        let argument = args[index].to_string_lossy();
        if argument == "--config" || argument == "--rpmdb-backend" || argument == "--tx-backend" {
            index += 2;
            continue;
        }
        if argument.starts_with("--config=")
            || argument.starts_with("--rpmdb-backend=")
            || argument.starts_with("--tx-backend=")
        {
            index += 1;
            continue;
        }
        if matches!(
            argument.as_ref(),
            "--debug" | "-h" | "--help" | "-V" | "--version"
        ) {
            index += 1;
            continue;
        }
        if argument.starts_with('-') {
            args.insert(1, std::ffi::OsString::from("install"));
            return args;
        }
        if known.contains(&argument.as_ref()) {
            return args;
        }
        args.insert(1, std::ffi::OsString::from("install"));
        return args;
    }

    args
}
