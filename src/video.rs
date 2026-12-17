//! Video / streaming-site support, delegated to the `yt-dlp` executable
//! (the successor of the youtube_dl library that FireDM embedded).

use crate::config::Settings;
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::Command;

#[derive(Debug, Clone, Default)]
pub struct VideoOptions {
    pub url: String,
    /// yt-dlp format selector, e.g. `bestvideo[height<=1080]+bestaudio/best`.
    pub format: Option<String>,
    pub audio_only: bool,
    pub subtitles: bool,
    pub playlist: bool,
    pub dir: Option<PathBuf>,
    pub connections: Option<usize>,
    pub speed_limit: Option<u64>,
}

/// Build the argument vector (exposed for testing).
pub fn build_args(opts: &VideoOptions, s: &Settings) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "--newline".into(),
        "--no-colors".into(),
        "--progress".into(),
    ];
    a.push("--concurrent-fragments".into());
    a.push(opts.connections.unwrap_or(s.connections).to_string());
    let limit = opts.speed_limit.unwrap_or(s.speed_limit);
    if limit > 0 {
        a.push("--limit-rate".into());
        a.push(limit.to_string());
    }
    if let Some(p) = &s.proxy {
        a.push("--proxy".into());
        a.push(p.clone());
    }
    if opts.audio_only {
        a.extend(["-x".into(), "--audio-format".into(), "mp3".into()]);
    } else if let Some(f) = &opts.format {
        a.push("-f".into());
        a.push(f.clone());
    }
    if opts.subtitles {
        a.extend(["--write-subs".into(), "--embed-subs".into()]);
    }
    a.push(
        if opts.playlist {
            "--yes-playlist"
        } else {
            "--no-playlist"
        }
        .into(),
    );
    let dir = opts.dir.clone().unwrap_or_else(|| s.download_dir.clone());
    a.push("-o".into());
    a.push(dir.join("%(title)s.%(ext)s").to_string_lossy().into_owned());
    a.push("--".into());
    a.push(opts.url.clone());
    a
}

pub async fn download_video(opts: &VideoOptions, s: &Settings) -> Result<()> {
    let exe = s.ytdlp_path.clone().unwrap_or_else(|| "yt-dlp".to_string());
    let status = Command::new(&exe)
        .args(build_args(opts, s))
        .stdin(Stdio::null())
        .status()
        .await
        .with_context(|| format!("could not start `{exe}`; install yt-dlp (and ffmpeg) or set ytdlp_path in the config"))?;
    if !status.success() {
        bail!("yt-dlp exited with {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args() {
        let s = Settings {
            connections: 4,
            speed_limit: 1000,
            ..Settings::default()
        };
        let o = VideoOptions {
            url: "https://v.example/x".into(),
            audio_only: true,
            ..Default::default()
        };
        let a = build_args(&o, &s);
        assert!(a.windows(2).any(|w| w == ["--concurrent-fragments", "4"]));
        assert!(a.contains(&"-x".to_string()));
        assert!(a.contains(&"--no-playlist".to_string()));
        assert_eq!(a.last().unwrap(), "https://v.example/x");
        assert_eq!(a[a.len() - 2], "--");
    }
}
