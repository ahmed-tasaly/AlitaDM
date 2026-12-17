# Changelog

## 2026.12.17
- Complete rewrite of FireDM in Rust and rename to **AlitaDM**.
- Segmented multi-connection downloads with resume, retry/backoff, shared speed limiter.
- Batch downloads (`-i urls.txt`, `-j N`), custom headers, proxy, SHA-256 verification.
- Streaming-site support through `yt-dlp` (`alitadm video`).
- TOML configuration; single static binary; CI + release workflows for 6 targets.
