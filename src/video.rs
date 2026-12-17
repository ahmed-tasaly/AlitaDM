//! Video / streaming-site support, delegated to the `yt-dlp` executable
//! (the successor of the youtube_dl library that FireDM embedded).

use crate::config::Settings;
use crate::engine::ProgressTracker;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

const PROG_PREFIX: &str = "ALITA_PROG|";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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

#[derive(Debug, Clone)]
pub struct VideoFormat {
    pub format_id: String,
    pub ext: String,
    pub resolution: String,
    pub filesize: Option<u64>,
    pub note: String,
}

impl VideoFormat {
    pub fn display_label(&self) -> String {
        let size = self
            .filesize
            .map(|b| format!(" ({})", crate::util::format_bytes(b)))
            .unwrap_or_default();
        let note = if self.note.is_empty() {
            String::new()
        } else {
            format!(" - {}", self.note)
        };
        format!(
            "{} [{}]{}{}  [id:{}]",
            self.resolution, self.ext, size, note, self.format_id
        )
    }
}

#[derive(Debug, Clone)]
pub struct VideoInfo {
    pub title: String,
    pub uploader: Option<String>,
    pub duration_secs: Option<u64>,
    pub formats: Vec<VideoFormat>,
}

fn ytdlp_command(s: &Settings) -> Command {
    let exe = s.ytdlp_path.clone().unwrap_or_else(|| "yt-dlp".to_string());
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: prevent console flash when spawned from AlitaDM.exe
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// Probe metadata and available formats for a video URL via `yt-dlp`.
pub async fn probe_video(url: &str, s: &Settings) -> Result<VideoInfo> {
    let mut cmd = ytdlp_command(s);
    cmd.args(["--dump-single-json", "--no-playlist", "--no-warnings"]);
    if let Some(p) = &s.proxy {
        cmd.args(["--proxy", p]);
    }
    cmd.args(["--", url]);
    cmd.stdin(Stdio::null());

    let out = cmd
        .output()
        .await
        .context("could not run `yt-dlp`; install yt-dlp or set ytdlp_path in Settings")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("yt-dlp probe failed: {}", err.trim());
    }
    parse_video_info_json(&out.stdout)
}

pub fn parse_video_info_json(bytes: &[u8]) -> Result<VideoInfo> {
    #[derive(Deserialize)]
    struct RawFormat {
        format_id: Option<String>,
        ext: Option<String>,
        resolution: Option<String>,
        width: Option<u64>,
        height: Option<u64>,
        filesize: Option<u64>,
        filesize_approx: Option<u64>,
        format_note: Option<String>,
        vcodec: Option<String>,
        acodec: Option<String>,
    }
    #[derive(Deserialize)]
    struct RawInfo {
        title: Option<String>,
        uploader: Option<String>,
        duration: Option<f64>,
        #[serde(default)]
        formats: Vec<RawFormat>,
    }

    let raw: RawInfo = serde_json::from_slice(bytes).context("parsing yt-dlp JSON")?;
    let mut formats: Vec<VideoFormat> = raw
        .formats
        .into_iter()
        .filter_map(|f| {
            let id = f.format_id?;
            let ext = f.ext.unwrap_or_else(|| "mp4".into());
            let resolution = match (f.width, f.height, f.resolution) {
                (Some(w), Some(h), _) if h > 0 => format!("{w}x{h}"),
                (_, _, Some(r)) if !r.is_empty() && r != "none" => r,
                _ => {
                    if f.vcodec.as_deref() == Some("none") {
                        "audio only".into()
                    } else {
                        "unknown".into()
                    }
                }
            };
            let mut note_parts = Vec::new();
            if let Some(n) = f.format_note.filter(|s| !s.is_empty()) {
                note_parts.push(n);
            }
            if f.vcodec.as_deref() != Some("none") && f.acodec.as_deref() == Some("none") {
                note_parts.push("video-only".into());
            }
            Some(VideoFormat {
                format_id: id,
                ext,
                resolution,
                filesize: f.filesize.or(f.filesize_approx),
                note: note_parts.join(", "),
            })
        })
        .collect();
    formats.reverse();

    Ok(VideoInfo {
        title: raw.title.unwrap_or_else(|| "Untitled Video".into()),
        uploader: raw.uploader,
        duration_secs: raw.duration.map(|d| d.max(0.0) as u64),
        formats,
    })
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
    download_video_tracked(opts, s, None).await
}

pub async fn download_video_tracked(
    opts: &VideoOptions,
    s: &Settings,
    tracker: Option<Arc<ProgressTracker>>,
) -> Result<()> {
    let mut args = vec![
        "--progress-template".to_string(),
        "download:ALITA_PROG|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(info.title)s.%(ext)s".to_string(),
    ];
    args.extend(build_args(opts, s));

    let mut cmd = ytdlp_command(s);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().context(
        "could not start `yt-dlp`; install yt-dlp (and ffmpeg) or set ytdlp_path in Settings",
    )?;

    if let Some(stdout) = child.stdout.take() {
        let tracker_clone = tracker.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some((dl, tot, fname)) = parse_progress_line(&line) {
                    if let Some(t) = &tracker_clone {
                        t.downloaded.store(dl, Ordering::Relaxed);
                        if let Some(total) = tot {
                            t.total.store(total, Ordering::Relaxed);
                            t.has_total.store(true, Ordering::Relaxed);
                        }
                        if let Some(name) = fname {
                            *t.filename.lock().unwrap() = Some(name);
                        }
                    }
                }
            }
        });
    }

    let status = tokio::select! {
        biased;
        _ = async {
            match &tracker {
                Some(t) => t.wait_cancelled().await,
                None => std::future::pending::<()>().await,
            }
        } => {
            let _ = child.kill().await;
            bail!("paused");
        }
        res = child.wait() => res?,
    };

    if !status.success() {
        bail!("yt-dlp exited with {status}");
    }
    Ok(())
}

/// Parse `ALITA_PROG|downloaded|total|estimate|filename` lines from yt-dlp.
pub fn parse_progress_line(line: &str) -> Option<(u64, Option<u64>, Option<String>)> {
    let rest = line.trim().strip_prefix(PROG_PREFIX)?;
    let mut parts = rest.splitn(4, '|');
    let dl: u64 = parts.next()?.trim().parse().ok()?;
    let tot_str = parts.next()?.trim();
    let est_str = parts.next()?.trim();
    let name_str = parts.next().unwrap_or("").trim();

    let total = tot_str
        .parse::<u64>()
        .ok()
        .or_else(|| est_str.parse::<u64>().ok())
        .filter(|&v| v > 0);
    let fname =
        (!name_str.is_empty() && !name_str.starts_with("NA.")).then(|| name_str.to_string());
    Some((dl, total, fname))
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

    #[test]
    fn parses_progress_line() {
        let line = "ALITA_PROG|1048576|NA|4194304|Cool Video.mp4";
        let (dl, tot, name) = parse_progress_line(line).unwrap();
        assert_eq!(dl, 1_048_576);
        assert_eq!(tot, Some(4_194_304));
        assert_eq!(name.as_deref(), Some("Cool Video.mp4"));
        assert!(parse_progress_line("[download] 12.3%").is_none());
    }

    #[test]
    fn parses_video_info_json() {
        let json = br#"{
            "title": "Sample",
            "uploader": "Channel",
            "duration": 125.4,
            "formats": [
                {"format_id": "140", "ext": "m4a", "vcodec": "none", "acodec": "mp4a", "filesize": 1000},
                {"format_id": "137", "ext": "mp4", "width": 1920, "height": 1080, "vcodec": "avc1", "acodec": "none", "filesize": 50000}
            ]
        }"#;
        let info = parse_video_info_json(json).unwrap();
        assert_eq!(info.title, "Sample");
        assert_eq!(info.duration_secs, Some(125));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].format_id, "137");
        assert_eq!(info.formats[0].resolution, "1920x1080");
    }
}
