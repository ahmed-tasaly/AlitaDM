# AlitaDM

[![CI](https://github.com/ahmed-tasaly/AlitaDM/actions/workflows/ci.yml/badge.svg)](https://github.com/ahmed-tasaly/AlitaDM/actions/workflows/ci.yml)
[![Release](https://github.com/ahmed-tasaly/AlitaDM/actions/workflows/release.yml/badge.svg)](https://github.com/ahmed-tasaly/AlitaDM/actions/workflows/release.yml)
[![License: LGPL-3.0-or-later](https://img.shields.io/badge/License-LGPL--3.0--or--later-blue.svg)](LICENSE)

**AlitaDM** is a fast, resumable, multi-connection download manager written in Rust — a ground-up rewrite of [FireDM](https://github.com/firedm/FireDM) designed as a single lightweight binary with no Python runtime dependencies.

## Features

- **Segmented Parallel Downloads**: Splits range-capable HTTP/HTTPS transfers across multiple concurrent connections (default: `8`) with automatic single-stream fallback when a server does not support byte ranges.
- **Crash-Safe Resume**: Persists segment progress to `.part` and `.alitadm` state files (validated by URL, size, and `ETag`). Interrupt with `Ctrl+C` and re-run the same command to resume.
- **Resilient Retries & Rate Limiting**: Per-segment exponential backoff on transient errors and a shared global bandwidth limiter (`-l 500k`, `-l 2M`).
- **Batch Queueing**: Download multiple URLs or read from a file (`-i urls.txt`) with configurable concurrency (`-j N`) and live multi-bar progress.
- **Security & Integrity**: Optional SHA-256 verification (`--sha256`), custom HTTP headers (`-H`), HTTP/HTTPS/SOCKS5 proxy support (`--proxy`), and collision-safe file naming.
- **Streaming Media Support**: Integrates with `yt-dlp` via `alitadm video` for video/audio downloads, format selection, playlists, and embedded subtitles.
- **Cross-Platform**: Pre-built binaries and CI support for Linux, Windows, and macOS (`x86_64` and `aarch64`).

## Installation

### Pre-built Binaries

Download the latest archive for your platform from the [Releases](https://github.com/ahmed-tasaly/AlitaDM/releases) page, extract it, and place `alitadm` (or `alitadm.exe`) on your `PATH`.

### Build from Source

Requires Rust `1.80+`:

```sh
git clone https://github.com/ahmed-tasaly/AlitaDM.git
cd AlitaDM
cargo build --release
```

The compiled binary is at `target/release/alitadm` (`target\release\alitadm.exe` on Windows).

## Usage

```sh
# Download a file with 16 connections and a 5 MiB/s speed limit
alitadm get https://example.com/big.iso -c 16 -l 5M

# Batch download from a URL list with 4 concurrent jobs
alitadm get -i urls.txt -j 4 -d ~/Downloads

# Custom headers and SHA-256 verification
alitadm get https://example.com/release.tar.gz -H "Authorization: Bearer TOKEN" --sha256 <hex>

# Inspect remote file metadata (size, filename, range support, ETag)
alitadm info https://example.com/big.iso

# Download video/audio using yt-dlp (requires yt-dlp; -x also requires ffmpeg)
alitadm video https://youtu.be/... -f "bestvideo[height<=1080]+bestaudio/best"
alitadm video https://youtu.be/... -x

# Manage configuration
alitadm config init
alitadm config path
alitadm config show
```

## Configuration

AlitaDM stores persistent defaults in a TOML configuration file (run `alitadm config path` to locate it):

```toml
download_dir = "/home/user/Downloads"
connections = 8
parallel_downloads = 3
speed_limit = 0
retries = 10
timeout_secs = 30
user_agent = "AlitaDM/2026.12.17"
min_segment_size = 1048576
```

Environment variables `ALITADM_DIR` and `ALITADM_PROXY` are also supported.

## FireDM Parity

| Component | FireDM (Python) | AlitaDM (Rust) |
|---|---|---|
| Download engine | `pycurl` multi-connection | `reqwest` + `tokio` segmented engine |
| Streaming media | Embedded `youtube_dl` / `yt-dlp` | External `yt-dlp` CLI (`alitadm video`) |
| Desktop GUI & systray | Tkinter | Not yet ported (CLI-first) |
| Browser integration & scheduler | Built-in | Not yet ported |

## License

Licensed under the [GNU Lesser General Public License v3.0 or later](LICENSE), inherited from FireDM.
