use alitadm::gui::run_gui;
use alitadm::manager::DownloadManager;
use alitadm::server;
use alitadm::util::{format_bytes, parse_size};
use alitadm::video::{download_video, VideoOptions};
use alitadm::{Downloader, Job, Settings};
use anyhow::{anyhow, Context, Result};
use clap::{Args, Parser, Subcommand};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[derive(Parser)]
#[command(
    name = "alitadm",
    version,
    about = "AlitaDM - fast multi-connection download manager"
)]
struct Cli {
    /// Increase log verbosity (-v, -vv).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Launch the desktop GUI (default when no subcommand is given).
    Gui,
    /// Run the headless local HTTP bridge for browser extensions.
    Serve {
        /// Port to listen on (defaults to settings.bridge_port).
        #[arg(short, long)]
        port: Option<u16>,
    },
    /// Download one or more files over HTTP(S).
    Get(GetArgs),
    /// Download a video/audio from a streaming site (needs yt-dlp).
    Video(VideoArgs),
    /// Show size, range support and filename for a URL.
    Info { url: String },
    /// Show or initialise the configuration file.
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the effective settings.
    Show,
    /// Print the config file path.
    Path,
    /// Write a default config file (does not overwrite).
    Init,
}

#[derive(Args)]
struct Common {
    /// Output directory.
    #[arg(short = 'd', long, env = "ALITADM_DIR")]
    dir: Option<PathBuf>,
    /// Connections per download.
    #[arg(short = 'c', long)]
    connections: Option<usize>,
    /// Speed limit, e.g. 500k, 2M (0 = unlimited).
    #[arg(short = 'l', long)]
    limit: Option<String>,
    /// Proxy URL (http://, socks5://).
    #[arg(long, env = "ALITADM_PROXY")]
    proxy: Option<String>,
}

#[derive(Args)]
struct GetArgs {
    /// URLs to download.
    urls: Vec<String>,
    /// Read URLs from a file (one per line, `#` comments allowed).
    #[arg(short = 'i', long)]
    input: Option<PathBuf>,
    /// Output file name (single URL only).
    #[arg(short = 'o', long)]
    output: Option<String>,
    /// Extra request header `Name: value` (repeatable).
    #[arg(short = 'H', long = "header")]
    headers: Vec<String>,
    /// Expected SHA-256 of the result.
    #[arg(long)]
    sha256: Option<String>,
    /// Overwrite an existing file instead of renaming.
    #[arg(long)]
    overwrite: bool,
    /// Parallel downloads when several URLs are given.
    #[arg(short = 'j', long)]
    jobs: Option<usize>,
    #[command(flatten)]
    common: Common,
}

#[derive(Args)]
struct VideoArgs {
    url: String,
    /// yt-dlp format selector.
    #[arg(short = 'f', long)]
    format: Option<String>,
    /// Extract audio only (mp3).
    #[arg(short = 'x', long)]
    audio: bool,
    /// Download and embed subtitles.
    #[arg(long)]
    subs: bool,
    /// Download the whole playlist.
    #[arg(long)]
    playlist: bool,
    #[command(flatten)]
    common: Common,
}

fn apply_common(s: &mut Settings, c: &Common) -> Result<()> {
    if let Some(d) = &c.dir {
        s.download_dir = d.clone();
    }
    if let Some(n) = c.connections {
        s.connections = n;
    }
    if let Some(l) = &c.limit {
        s.speed_limit = parse_size(l)?;
    }
    if let Some(p) = &c.proxy {
        s.proxy = Some(p.clone());
    }
    Ok(())
}

fn parse_header(h: &str) -> Result<(String, String)> {
    let (k, v) = h
        .split_once(':')
        .ok_or_else(|| anyhow!("header must look like `Name: value`: {h}"))?;
    Ok((k.trim().to_string(), v.trim().to_string()))
}

fn read_url_file(p: &PathBuf) -> Result<Vec<String>> {
    Ok(std::fs::read_to_string(p)
        .with_context(|| format!("reading {}", p.display()))?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect())
}

fn bar_style() -> ProgressStyle {
    ProgressStyle::with_template(
        "{msg:30!} [{bar:30.cyan/blue}] {bytes}/{total_bytes} {bytes_per_sec} eta {eta}",
    )
    .unwrap()
    .progress_chars("=> ")
}

fn main() {
    let cli = Cli::parse();
    let level = match cli.verbose {
        0 => "warn",
        1 => "info",
        _ => "debug",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| level.into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let res = match cli.cmd.unwrap_or(Cmd::Gui) {
        Cmd::Gui => Settings::load().and_then(run_gui),
        cmd => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(run_async(cmd))),
    };

    if let Err(e) = res {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run_async(cmd: Cmd) -> Result<()> {
    let mut settings = Settings::load()?;
    match cmd {
        Cmd::Gui => unreachable!(),
        Cmd::Serve { port } => {
            let port = port.unwrap_or(settings.bridge_port);
            let mgr = DownloadManager::new(tokio::runtime::Handle::current(), settings);
            tokio::select! {
                r = server::serve(mgr, port) => r?,
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        Cmd::Config { action } => match action.unwrap_or(ConfigAction::Show) {
            ConfigAction::Show => println!("{}", toml::to_string_pretty(&settings)?),
            ConfigAction::Path => println!(
                "{}",
                Settings::config_path().context("no config dir")?.display()
            ),
            ConfigAction::Init => {
                let path = Settings::config_path().context("no config dir")?;
                if path.exists() {
                    println!("exists: {}", path.display());
                } else {
                    println!("wrote {}", settings.save()?.display());
                }
            }
        },
        Cmd::Info { url } => {
            let dm = Downloader::new(settings)?;
            let info = dm.probe(&Job::new(url)).await?;
            println!("url:       {}", info.final_url);
            println!("filename:  {}", info.filename);
            println!(
                "size:      {}",
                info.size.map_or("unknown".into(), format_bytes)
            );
            println!(
                "resumable: {}",
                if info.accepts_ranges {
                    "yes (multi-connection)"
                } else {
                    "no"
                }
            );
            if let Some(e) = info.etag {
                println!("etag:      {e}");
            }
        }
        Cmd::Video(a) => {
            apply_common(&mut settings, &a.common)?;
            let opts = VideoOptions {
                url: a.url,
                format: a.format,
                audio_only: a.audio,
                subtitles: a.subs,
                playlist: a.playlist,
                dir: None,
                connections: None,
                speed_limit: None,
            };
            download_video(&opts, &settings).await?;
        }
        Cmd::Get(a) => {
            apply_common(&mut settings, &a.common)?;
            let mut urls = a.urls.clone();
            if let Some(f) = &a.input {
                urls.extend(read_url_file(f)?);
            }
            if urls.is_empty() {
                return Err(anyhow!("no URLs given (pass URLs or --input FILE)"));
            }
            if a.output.is_some() && urls.len() > 1 {
                return Err(anyhow!("--output only works with a single URL"));
            }
            let headers = a
                .headers
                .iter()
                .map(|h| parse_header(h))
                .collect::<Result<Vec<_>>>()?;
            let parallel = a.jobs.unwrap_or(settings.parallel_downloads).max(1);
            let dm = Arc::new(Downloader::new(settings)?);
            let mp = MultiProgress::new();
            let sem = Arc::new(Semaphore::new(parallel));
            let mut tasks = tokio::task::JoinSet::new();

            for url in urls {
                let mut job = Job::new(url.clone());
                job.filename = a.output.clone();
                job.headers = headers.clone();
                job.overwrite = a.overwrite;
                job.sha256 = a.sha256.clone();
                let (dm, sem, mp) = (dm.clone(), sem.clone(), mp.clone());
                tasks.spawn(async move {
                    let _permit = sem.acquire_owned().await.unwrap();
                    let bar = mp.add(ProgressBar::new(0));
                    bar.set_style(bar_style());
                    bar.set_message(url.clone());
                    let res = dm.download(&job, Some(bar.clone())).await;
                    if res.is_err() {
                        bar.abandon_with_message("failed");
                    }
                    (url, res)
                });
            }

            let mut failed = 0;
            tokio::select! {
                _ = async {
                    while let Some(r) = tasks.join_next().await {
                        match r {
                            Ok((_, Ok(p))) => mp.println(format!("saved {}", p.display())).ok().unwrap_or(()),
                            Ok((u, Err(e))) => {
                                failed += 1;
                                mp.println(format!("FAILED {u}: {e:#}")).ok().unwrap_or(());
                            }
                            Err(e) => {
                                failed += 1;
                                eprintln!("task error: {e}");
                            }
                        }
                    }
                } => {}
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("\ninterrupted - progress saved, re-run the same command to resume");
                    std::process::exit(130);
                }
            }
            if failed > 0 {
                return Err(anyhow!("{failed} download(s) failed"));
            }
        }
    }
    Ok(())
}
