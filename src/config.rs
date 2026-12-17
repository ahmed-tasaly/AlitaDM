//! Persistent user settings (TOML).

use anyhow::{Context, Result};
use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Where finished downloads are stored.
    pub download_dir: PathBuf,
    /// Connections (segments in flight) per download.
    pub connections: usize,
    /// Downloads processed in parallel for batches.
    pub parallel_downloads: usize,
    /// Global speed limit in bytes/second (0 = unlimited).
    pub speed_limit: u64,
    /// Retries per segment without progress before giving up.
    pub retries: u32,
    /// Network inactivity timeout in seconds.
    pub timeout_secs: u64,
    /// Optional proxy URL (http, https, socks5).
    pub proxy: Option<String>,
    pub user_agent: String,
    /// Lower bound for a segment, in bytes.
    pub min_segment_size: u64,
    /// Explicit path to yt-dlp (otherwise looked up on PATH).
    pub ytdlp_path: Option<String>,
    /// Local HTTP bridge port for the browser extension.
    pub bridge_port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        let download_dir = UserDirs::new()
            .and_then(|d| d.download_dir().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            download_dir,
            connections: 8,
            parallel_downloads: 3,
            speed_limit: 0,
            retries: 10,
            timeout_secs: 30,
            proxy: None,
            user_agent: format!("AlitaDM/{}", env!("CARGO_PKG_VERSION")),
            min_segment_size: 1024 * 1024,
            ytdlp_path: None,
            bridge_port: 47392,
        }
    }
}

impl Settings {
    pub fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("", "", "AlitaDM").map(|d| d.config_dir().join("config.toml"))
    }

    /// Load from disk; missing file yields defaults.
    pub fn load() -> Result<Self> {
        let Some(path) = Self::config_path() else {
            return Ok(Self::default());
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<PathBuf> {
        let path = Self::config_path().context("no config directory available")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_partial() {
        let s = Settings::default();
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.connections, s.connections);
        let partial: Settings = toml::from_str("connections = 3").unwrap();
        assert_eq!(partial.connections, 3);
        assert_eq!(partial.retries, 10);
    }
}
