use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Result};

use urpm_api::{
    ConfigView, Downloader, FetchOutcome, FetchRequest, Media, ProgressSink, TransportCapabilities,
};
use urpm_config::{add_media, remove_media, AppConfig, LoadOptions};
use urpm_dl_curl::HttpDownloader;
use urpm_dl_file::FileDownloader;
use urpm_download::DownloadPolicy;
use urpm_media::update_all;

use crate::MediaAction;

pub fn run(action: MediaAction, config_path: Option<&str>) -> Result<()> {
    let options = LoadOptions {
        config_path: config_path.map(PathBuf::from),
        ..LoadOptions::default()
    };

    match action {
        MediaAction::Add { name, url } => {
            let path = resolved_config(&options);
            add_media(&path, &name, &url)?;
            println!("medium \"{name}\" added: {url}");
            Ok(())
        }
        MediaAction::Remove { name } => {
            let path = resolved_config(&options);
            if remove_media(&path, &name)? {
                println!("medium \"{name}\" removed");
                Ok(())
            } else {
                bail!("medium \"{name}\" is not configured")
            }
        }
        MediaAction::List => {
            let config = AppConfig::load(options)?;
            for media in config.media() {
                println!("{}", media.name);
            }
            Ok(())
        }
        MediaAction::Update => {
            let config = AppConfig::load(options)?;
            let local_root = config
                .root()
                .map(|root| root.join("var/lib/urpmi"))
                .unwrap_or_else(|| PathBuf::from("/var/lib/urpmi"));

            let downloader = RoutingDownloader::new();
            let policy = DownloadPolicy {
                retry_delay: Duration::from_millis(200),
                ..DownloadPolicy::default()
            };
            let mut progress = SilentProgress;
            let reports = update_all(
                config.media(),
                &local_root,
                &downloader,
                &policy,
                &mut progress,
            );

            let mut failed = false;
            for report in &reports {
                if !report.errors.is_empty() {
                    failed = true;
                    for error in &report.errors {
                        eprintln!("medium \"{}\": {error}", report.media);
                    }
                } else if report.skipped {
                    println!("medium \"{}\" skipped", report.media);
                } else if report.updated.is_empty() {
                    println!("medium \"{}\" is up-to-date", report.media);
                } else {
                    println!(
                        "medium \"{}\": updated {}",
                        report.media,
                        report.updated.join(", ")
                    );
                }
            }

            if failed {
                bail!("some media failed to update");
            }
            Ok(())
        }
    }
}

/// Implements query modes that only need configuration data.
pub fn show_config(
    config_path: Option<&str>,
    list_media: bool,
    list_url: bool,
    dump_config: bool,
) -> Result<()> {
    let options = LoadOptions {
        config_path: config_path.map(PathBuf::from),
        ..LoadOptions::default()
    };
    let config = AppConfig::load(options)?;

    if list_url {
        print_media_table(config.media());
    } else if list_media {
        for media in config.media() {
            println!("{}", media.name);
        }
    }

    if dump_config {
        print!("{}", config.to_config_string());
    }

    Ok(())
}

/// Prints media as aligned columns.
pub fn print_media_table(media: &[Media]) {
    let width = media
        .iter()
        .map(|entry| entry.name.chars().count())
        .max()
        .unwrap_or(0);
    for entry in media {
        let state = if entry.enabled { "" } else { " (disabled)" };
        println!(
            "{:<width$}  {}{}",
            entry.name,
            entry.url,
            state,
            width = width
        );
    }
}

fn resolved_config(options: &LoadOptions) -> PathBuf {
    options.config_path.clone().unwrap_or_else(|| {
        match std::env::var_os("URPMI_ROOT").map(PathBuf::from) {
            Some(root) => root.join("etc/urpmi/urpmi.cfg"),
            None => PathBuf::from("/etc/urpmi/urpmi.cfg"),
        }
    })
}

pub(crate) struct RoutingDownloader {
    http: HttpDownloader,
    file: FileDownloader,
}

impl RoutingDownloader {
    pub(crate) fn new() -> Self {
        Self {
            http: HttpDownloader::new(),
            file: FileDownloader,
        }
    }
}

impl Downloader for RoutingDownloader {
    fn fetch(
        &self,
        req: &FetchRequest,
        progress: &mut dyn ProgressSink,
    ) -> urpm_api::Result<FetchOutcome> {
        if req.url.starts_with("http://") || req.url.starts_with("https://") {
            self.http.fetch(req, progress)
        } else {
            self.file.fetch(req, progress)
        }
    }

    fn capabilities(&self) -> TransportCapabilities {
        let http = self.http.capabilities();
        let file = self.file.capabilities();
        TransportCapabilities {
            resume: http.resume && file.resume,
            range: http.range && file.range,
            proxy: http.proxy,
            tls: http.tls,
            ftp: http.ftp || file.ftp,
        }
    }
}

struct SilentProgress;

impl ProgressSink for SilentProgress {
    fn start(&mut self, _label: &str, _total: Option<u64>) {}
    fn advance(&mut self, _bytes: u64) {}
    fn finish(&mut self) {}
}
