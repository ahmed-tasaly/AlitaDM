//! Segmented, resumable download engine.

use crate::config::Settings;
use crate::limiter::RateLimiter;
use crate::probe::{probe, ProbeInfo};
use crate::util::{sanitize_filename, unique_path, write_all_at};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use indicatif::ProgressBar;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinSet;

const STATE_EXT: &str = "alitadm";
const PART_EXT: &str = "part";

/// Thread-safe progress & cancellation handle shared with the GUI/API.
#[derive(Debug, Default)]
pub struct ProgressTracker {
    pub downloaded: AtomicU64,
    pub total: AtomicU64,
    pub has_total: AtomicBool,
    pub cancelled: AtomicBool,
    pub cancel_notify: Notify,
    pub filename: Mutex<Option<String>>,
    /// Per-segment progress `(start, end, done)`.
    pub segments: Mutex<Vec<(u64, u64, u64)>>,
}

impl ProgressTracker {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancel_notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub async fn wait_cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        loop {
            let fut = self.cancel_notify.notified();
            if self.is_cancelled() {
                return;
            }
            fut.await;
            if self.is_cancelled() {
                return;
            }
        }
    }
}

async fn wait_opt_cancelled(tracker: Option<&ProgressTracker>) {
    match tracker {
        Some(t) => t.wait_cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

/// One download job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub url: String,
    /// Output directory (defaults to settings.download_dir).
    pub dir: Option<PathBuf>,
    /// Explicit output filename.
    pub filename: Option<String>,
    pub headers: Vec<(String, String)>,
    pub connections: Option<usize>,
    pub overwrite: bool,
    pub sha256: Option<String>,
}

impl Job {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            dir: None,
            filename: None,
            headers: vec![],
            connections: None,
            overwrite: false,
            sha256: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct SegState {
    start: u64,
    end: u64,
    done: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct State {
    url: String,
    size: u64,
    etag: Option<String>,
    segments: Vec<SegState>,
}

struct Seg {
    start: u64,
    end: u64,
    done: AtomicU64,
}

impl Seg {
    fn len(&self) -> u64 {
        self.end - self.start + 1
    }
}

/// Split `size` bytes into segments of at least `min_seg` bytes, aiming for
/// roughly four segments per connection for good load balancing.
pub fn plan_segments(size: u64, connections: usize, min_seg: u64) -> Vec<(u64, u64)> {
    if size == 0 {
        return vec![];
    }
    let target = size.div_ceil((connections.max(1) as u64) * 4);
    let seg_size = target.max(min_seg.max(1));
    let mut out = Vec::new();
    let mut start = 0;
    while start < size {
        let end = (start + seg_size - 1).min(size - 1);
        out.push((start, end));
        start = end + 1;
    }
    out
}

pub struct Downloader {
    client: Client,
    settings: Settings,
    limiter: Arc<RateLimiter>,
}

impl Downloader {
    pub fn new(settings: Settings) -> Result<Self> {
        let mut b = Client::builder()
            .user_agent(settings.user_agent.clone())
            .connect_timeout(Duration::from_secs(settings.timeout_secs))
            .redirect(reqwest::redirect::Policy::limited(20));
        if let Some(p) = &settings.proxy {
            b = b.proxy(reqwest::Proxy::all(p).with_context(|| format!("bad proxy {p}"))?);
        }
        let limiter = Arc::new(RateLimiter::new(settings.speed_limit));
        Ok(Self {
            client: b.build()?,
            settings,
            limiter,
        })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub async fn probe(&self, job: &Job) -> Result<ProbeInfo> {
        let url = url::Url::parse(&job.url).with_context(|| format!("invalid URL {}", job.url))?;
        probe(&self.client, &url, &build_headers(&job.headers)?).await
    }

    /// Run the job; returns the final path.
    pub async fn download(&self, job: &Job, bar: Option<ProgressBar>) -> Result<PathBuf> {
        self.download_tracked(job, bar, None).await
    }

    /// Run the job with an optional shared progress and cancellation tracker.
    pub async fn download_tracked(
        &self,
        job: &Job,
        bar: Option<ProgressBar>,
        tracker: Option<Arc<ProgressTracker>>,
    ) -> Result<PathBuf> {
        let headers = build_headers(&job.headers)?;
        let info = self.probe(job).await?;
        let dir = job
            .dir
            .clone()
            .unwrap_or_else(|| self.settings.download_dir.clone());
        tokio::fs::create_dir_all(&dir).await?;
        let name = job
            .filename
            .as_deref()
            .map(sanitize_filename)
            .unwrap_or_else(|| info.filename.clone());
        let mut target = dir.join(&name);

        let part = with_ext(&target, PART_EXT);
        let state_path = with_ext(&target, STATE_EXT);
        let resumable = part.exists() && state_path.exists();

        if target.exists() && !resumable {
            if job.overwrite {
                tokio::fs::remove_file(&target).await?;
            } else {
                target = unique_path(&target);
            }
        }
        if let Some(t) = &tracker {
            if let Some(fname) = target.file_name().map(|s| s.to_string_lossy().into_owned()) {
                *t.filename.lock().unwrap() = Some(fname);
            }
            if let Some(sz) = info.size {
                t.total.store(sz, Ordering::Relaxed);
                t.has_total.store(true, Ordering::Relaxed);
            }
        }
        let part = with_ext(&target, PART_EXT);
        let state_path = with_ext(&target, STATE_EXT);

        let conns = job
            .connections
            .unwrap_or(self.settings.connections)
            .clamp(1, 64);

        match info.size {
            Some(size) if info.accepts_ranges && size > 0 => {
                self.segmented(
                    &info,
                    &headers,
                    size,
                    conns,
                    &part,
                    &state_path,
                    bar.as_ref(),
                    tracker.clone(),
                )
                .await?
            }
            _ => {
                self.single(&info, &headers, &part, bar.as_ref(), tracker.clone())
                    .await?
            }
        }

        tokio::fs::rename(&part, &target)
            .await
            .context("finalising file")?;
        let _ = tokio::fs::remove_file(&state_path).await;

        if let Some(expected) = &job.sha256 {
            let p = target.clone();
            let got = tokio::task::spawn_blocking(move || sha256_file(&p)).await??;
            if !got.eq_ignore_ascii_case(expected.trim()) {
                bail!(
                    "SHA-256 mismatch for {}: expected {expected}, got {got}",
                    target.display()
                );
            }
        }
        if let Some(b) = &bar {
            b.finish_with_message("done");
        }
        Ok(target)
    }

    #[allow(clippy::too_many_arguments)]
    async fn segmented(
        &self,
        info: &ProbeInfo,
        headers: &HeaderMap,
        size: u64,
        conns: usize,
        part: &Path,
        state_path: &Path,
        bar: Option<&ProgressBar>,
        tracker: Option<Arc<ProgressTracker>>,
    ) -> Result<()> {
        let segs: Vec<Arc<Seg>> = match load_state(state_path, &info.final_url, size, &info.etag) {
            Some(st) if part.exists() => st
                .segments
                .into_iter()
                .map(|s| {
                    Arc::new(Seg {
                        start: s.start,
                        end: s.end,
                        done: AtomicU64::new(s.done),
                    })
                })
                .collect(),
            _ => plan_segments(size, conns, self.settings.min_segment_size)
                .into_iter()
                .map(|(s, e)| {
                    Arc::new(Seg {
                        start: s,
                        end: e,
                        done: AtomicU64::new(0),
                    })
                })
                .collect(),
        };

        let file = {
            let f = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .read(true)
                .open(part)?;
            if f.metadata()?.len() != size {
                f.set_len(size)?;
            }
            Arc::new(f)
        };

        let total = Arc::new(AtomicU64::new(
            segs.iter().map(|s| s.done.load(Ordering::Relaxed)).sum(),
        ));
        if let Some(b) = bar {
            b.set_length(size);
            b.set_position(total.load(Ordering::Relaxed));
        }
        if let Some(t) = &tracker {
            t.total.store(size, Ordering::Relaxed);
            t.has_total.store(true, Ordering::Relaxed);
            t.downloaded
                .store(total.load(Ordering::Relaxed), Ordering::Relaxed);
            *t.segments.lock().unwrap() = segs
                .iter()
                .map(|s| (s.start, s.end, s.done.load(Ordering::Relaxed)))
                .collect();
        }

        let queue: Arc<Mutex<VecDeque<usize>>> = Arc::new(Mutex::new(
            segs.iter()
                .enumerate()
                .filter(|(_, s)| s.done.load(Ordering::Relaxed) < s.len())
                .map(|(i, _)| i)
                .collect(),
        ));

        // Periodic state persistence + progress reporting.
        let saver = {
            let segs = segs.clone();
            let total = total.clone();
            let url = info.final_url.to_string();
            let etag = info.etag.clone();
            let path = state_path.to_path_buf();
            let bar = bar.cloned();
            let tracker_saver = tracker.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(250));
                let mut n = 0u32;
                loop {
                    tick.tick().await;
                    let cur = total.load(Ordering::Relaxed);
                    if let Some(b) = &bar {
                        b.set_position(cur);
                    }
                    if let Some(t) = &tracker_saver {
                        t.downloaded.store(cur, Ordering::Relaxed);
                        *t.segments.lock().unwrap() = segs
                            .iter()
                            .map(|s| (s.start, s.end, s.done.load(Ordering::Relaxed)))
                            .collect();
                    }
                    n += 1;
                    if n % 4 == 0 {
                        let _ = save_state(&path, &url, size, &etag, &segs);
                    }
                }
            })
        };

        let workers = conns.min(queue.lock().unwrap().len().max(1));
        let mut set = JoinSet::new();
        for _ in 0..workers {
            let ctx = WorkerCtx {
                client: self.client.clone(),
                url: info.final_url.clone(),
                headers: headers.clone(),
                segs: segs.clone(),
                queue: queue.clone(),
                file: file.clone(),
                total: total.clone(),
                limiter: self.limiter.clone(),
                retries: self.settings.retries,
                timeout: Duration::from_secs(self.settings.timeout_secs),
                tracker: tracker.clone(),
            };
            set.spawn(worker(ctx));
        }

        let mut result: Result<()> = Ok(());
        while let Some(r) = set.join_next().await {
            let r = r
                .map_err(|e| anyhow!("worker panicked: {e}"))
                .and_then(|x| x);
            if let Err(e) = r {
                result = Err(e);
                set.abort_all();
            }
        }
        saver.abort();
        // Persist final state (so failed/interrupted downloads can resume).
        save_state(state_path, info.final_url.as_str(), size, &info.etag, &segs)?;
        if let Some(b) = bar {
            b.set_position(total.load(Ordering::Relaxed));
        }
        if let Some(t) = &tracker {
            t.downloaded
                .store(total.load(Ordering::Relaxed), Ordering::Relaxed);
            *t.segments.lock().unwrap() = segs
                .iter()
                .map(|s| (s.start, s.end, s.done.load(Ordering::Relaxed)))
                .collect();
        }
        result?;
        if segs
            .iter()
            .any(|s| s.done.load(Ordering::Relaxed) != s.len())
        {
            bail!("download incomplete");
        }
        file.sync_all().ok();
        Ok(())
    }

    /// Fallback for servers without range support / unknown size.
    async fn single(
        &self,
        info: &ProbeInfo,
        headers: &HeaderMap,
        part: &Path,
        bar: Option<&ProgressBar>,
        tracker: Option<Arc<ProgressTracker>>,
    ) -> Result<()> {
        let req = self
            .client
            .get(info.final_url.clone())
            .headers(headers.clone())
            .send();
        let resp = tokio::select! {
            biased;
            _ = wait_opt_cancelled(tracker.as_deref()) => bail!("paused"),
            r = req => r?.error_for_status()?,
        };
        let content_len = resp.content_length();
        if let (Some(b), Some(len)) = (bar, content_len) {
            b.set_length(len);
        }
        if let (Some(t), Some(len)) = (&tracker, content_len) {
            t.total.store(len, Ordering::Relaxed);
            t.has_total.store(true, Ordering::Relaxed);
        }
        let file = File::create(part)?;
        let mut stream = resp.bytes_stream();
        let timeout = Duration::from_secs(self.settings.timeout_secs);
        let mut offset = 0u64;
        loop {
            let next = tokio::select! {
                biased;
                _ = wait_opt_cancelled(tracker.as_deref()) => bail!("paused"),
                r = tokio::time::timeout(timeout, stream.next()) => {
                    r.map_err(|_| anyhow!("timed out"))?
                }
            };
            let Some(chunk) = next else { break };
            let chunk = chunk?;
            self.limiter.acquire(chunk.len()).await;
            let f = &file;
            tokio::task::block_in_place(|| write_all_at(f, &chunk, offset))?;
            offset += chunk.len() as u64;
            if let Some(b) = bar {
                b.set_position(offset);
            }
            if let Some(t) = &tracker {
                t.downloaded.store(offset, Ordering::Relaxed);
            }
        }
        file.sync_all().ok();
        Ok(())
    }
}

struct WorkerCtx {
    client: Client,
    url: url::Url,
    headers: HeaderMap,
    segs: Vec<Arc<Seg>>,
    queue: Arc<Mutex<VecDeque<usize>>>,
    file: Arc<File>,
    total: Arc<AtomicU64>,
    limiter: Arc<RateLimiter>,
    retries: u32,
    timeout: Duration,
    tracker: Option<Arc<ProgressTracker>>,
}

async fn worker(ctx: WorkerCtx) -> Result<()> {
    loop {
        if ctx.tracker.as_ref().is_some_and(|t| t.is_cancelled()) {
            bail!("paused");
        }
        let idx = ctx.queue.lock().unwrap().pop_front();
        let Some(idx) = idx else { return Ok(()) };
        let seg = ctx.segs[idx].clone();
        let mut failures = 0u32;
        while seg.done.load(Ordering::Relaxed) < seg.len() {
            if ctx.tracker.as_ref().is_some_and(|t| t.is_cancelled()) {
                bail!("paused");
            }
            let before = seg.done.load(Ordering::Relaxed);
            match fetch_range(&ctx, &seg).await {
                Ok(()) => {}
                Err(e) => {
                    if ctx.tracker.as_ref().is_some_and(|t| t.is_cancelled()) {
                        return Err(e);
                    }
                    if seg.done.load(Ordering::Relaxed) > before {
                        failures = 0; // made progress, so the connection is basically healthy
                    }
                    failures += 1;
                    if failures > ctx.retries {
                        return Err(e.context(format!(
                            "segment {}-{} failed after {} retries",
                            seg.start, seg.end, ctx.retries
                        )));
                    }
                    let backoff = Duration::from_millis((250u64 << failures.min(6)).min(15_000));
                    tracing::debug!(
                        "segment {}-{} error: {e:#}; retry in {backoff:?}",
                        seg.start,
                        seg.end
                    );
                    tokio::select! {
                        biased;
                        _ = wait_opt_cancelled(ctx.tracker.as_deref()) => bail!("paused"),
                        _ = tokio::time::sleep(backoff) => {}
                    }
                }
            }
        }
    }
}

async fn fetch_range(ctx: &WorkerCtx, seg: &Seg) -> Result<()> {
    let done = seg.done.load(Ordering::Relaxed);
    let pos = seg.start + done;
    let req = ctx
        .client
        .get(ctx.url.clone())
        .headers(ctx.headers.clone())
        .header(RANGE, format!("bytes={pos}-{}", seg.end))
        .send();
    let resp = tokio::select! {
        biased;
        _ = wait_opt_cancelled(ctx.tracker.as_deref()) => bail!("paused"),
        r = req => r?,
    };
    if resp.status() != StatusCode::PARTIAL_CONTENT {
        bail!("expected 206 Partial Content, got {}", resp.status());
    }
    let mut stream = resp.bytes_stream();
    let mut offset = pos;
    loop {
        let next = tokio::select! {
            biased;
            _ = wait_opt_cancelled(ctx.tracker.as_deref()) => bail!("paused"),
            r = tokio::time::timeout(ctx.timeout, stream.next()) => {
                r.map_err(|_| anyhow!("read timed out"))?
            }
        };
        let Some(chunk) = next else { break };
        let chunk = chunk?;
        let remaining = (seg.end + 1 - offset) as usize;
        let data = &chunk[..chunk.len().min(remaining)];
        if data.is_empty() {
            break;
        }
        ctx.limiter.acquire(data.len()).await;
        let f = &ctx.file;
        tokio::task::block_in_place(|| write_all_at(f, data, offset))?;
        offset += data.len() as u64;
        seg.done.fetch_add(data.len() as u64, Ordering::Relaxed);
        ctx.total.fetch_add(data.len() as u64, Ordering::Relaxed);
        if offset > seg.end {
            break;
        }
    }
    if offset <= seg.end {
        bail!("stream ended early at byte {offset}");
    }
    Ok(())
}

fn build_headers(pairs: &[(String, String)]) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        map.insert(
            HeaderName::from_bytes(k.as_bytes()).with_context(|| format!("bad header name {k}"))?,
            HeaderValue::from_str(v).with_context(|| format!("bad header value for {k}"))?,
        );
    }
    Ok(map)
}

fn with_ext(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

fn load_state(path: &Path, url: &url::Url, size: u64, etag: &Option<String>) -> Option<State> {
    let st: State = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let sane = st.size == size
        && st.url == url.as_str()
        && st.etag == *etag
        && st
            .segments
            .iter()
            .all(|s| s.end >= s.start && s.done <= s.end - s.start + 1);
    sane.then_some(st)
}

fn save_state(
    path: &Path,
    url: &str,
    size: u64,
    etag: &Option<String>,
    segs: &[Arc<Seg>],
) -> Result<()> {
    let st = State {
        url: url.to_string(),
        size,
        etag: etag.clone(),
        segments: segs
            .iter()
            .map(|s| SegState {
                start: s.start,
                end: s.end,
                done: s.done.load(Ordering::Relaxed),
            })
            .collect(),
    };
    let tmp = with_ext(path, "tmp");
    std::fs::write(&tmp, serde_json::to_vec(&st)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_cover_everything() {
        for (size, conns, min) in [
            (1u64, 8usize, 1u64 << 20),
            (10_000_000, 8, 1 << 20),
            (123_456_789, 16, 1 << 20),
            (5, 4, 1),
        ] {
            let p = plan_segments(size, conns, min);
            assert_eq!(p.first().unwrap().0, 0);
            assert_eq!(p.last().unwrap().1, size - 1);
            for w in p.windows(2) {
                assert_eq!(w[0].1 + 1, w[1].0);
            }
        }
        assert!(plan_segments(0, 4, 1).is_empty());
    }

    #[tokio::test]
    async fn cancel_wakes_waiters() {
        let tracker = ProgressTracker::new();
        let t2 = tracker.clone();
        let handle = tokio::spawn(async move {
            t2.wait_cancelled().await;
        });
        tokio::task::yield_now().await;
        tracker.cancel();
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("wait_cancelled did not wake")
            .unwrap();
    }
}
