# AlitaDM

Fast, resumable, multi-connection download manager written in Rust — a ground-up rewrite of
[FireDM](https://github.com/firedm/FireDM) (Python/pycurl/Tk). One small static binary, no Python runtime.

## Features
- Segmented parallel downloads (default 8 connections) with automatic fallback for servers without range support
- Resume after crash/Ctrl-C (`.part` + `.alitadm` state file, validated by URL/size/ETag)
- Per-segment retry with exponential backoff; shared global speed limiter
- Batch mode: many URLs / `-i urls.txt`, `-j` parallel downloads, multi-bar progress
- Custom headers, proxy (http/socks5), SHA-256 verification, safe auto-rename of existing files
- Video/audio from streaming sites via `yt-dlp` (`alitadm video`)
- TOML config, cross-platform (Linux, Windows, macOS; x86_64 + ARM64)

## Usage
```sh
alitadm get https://example.com/big.iso -c 16 -l 5M
alitadm get -i urls.txt -j 4 -d ~/Downloads
alitadm get URL -H "Authorization: Bearer TOKEN" --sha256 <hash>
alitadm info URL
alitadm video https://youtu.be/... -f "bestvideo[height<=1080]+bestaudio/best"
alitadm video URL -x            # audio only (mp3, needs ffmpeg)
alitadm config path|show|init
```
Interrupted? Run the same command again to resume.

## Build
```sh
cargo build --release   # target/release/alitadm
cargo test
```

## FireDM parity
| FireDM | AlitaDM |
|---|---|
| pycurl multi-connection engine | reqwest + tokio segmented engine |
| youtube_dl / yt-dlp library | `yt-dlp` executable |
| Tk GUI, systray | not yet ported (CLI first) |
| browser integration, scheduler, auto-update | not yet ported |

License: LGPL-3.0-or-later (inherited from FireDM).
