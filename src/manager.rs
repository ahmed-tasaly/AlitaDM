//! Shared download queue & lifecycle manager for the GUI and HTTP bridge.

use crate::config::Settings;
use crate::engine::{Downloader, Job, ProgressTracker};
use crate::video::{download_video, VideoOptions};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadDto {
    pub id: u64,
    pub url: String,
    pub filename: String,
    pub dir: PathBuf,
    pub is_video: bool,
    pub status: ItemStatus,
    pub error: Option<String>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed_bps: f64,
    pub connections: usize,
    pub output_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnqueueHttpRequest {
    pub url: String,
    pub filename: Option<String>,
    pub dir: Option<PathBuf>,
    pub connections: Option<usize>,
    pub sha256: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnqueueVideoRequest {
    pub url: String,
    pub format: Option<String>,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub subtitles: bool,
    #[serde(default)]
    pub playlist: bool,
    pub dir: Option<PathBuf>,
    pub connections: Option<usize>,
}

struct ManagedItem {
    id: u64,
    url: String,
    filename: String,
    dir: PathBuf,
    is_video: bool,
    http_job: Option<Job>,
    video_opts: Option<VideoOptions>,
    status: ItemStatus,
    error: Option<String>,
    tracker: Arc<ProgressTracker>,
    last_bytes: u64,
    last_tick: Instant,
    speed_bps: f64,
    connections: usize,
    output_path: Option<PathBuf>,
}

pub struct DownloadManager {
    rt: Handle,
    settings: Mutex<Settings>,
    items: Mutex<Vec<ManagedItem>>,
    sem: Mutex<Arc<Semaphore>>,
    next_id: AtomicU64,
}

impl DownloadManager {
    pub fn new(rt: Handle, settings: Settings) -> Arc<Self> {
        let parallel = settings.parallel_downloads.max(1);
        Arc::new(Self {
            rt,
            settings: Mutex::new(settings),
            items: Mutex::new(Vec::new()),
            sem: Mutex::new(Arc::new(Semaphore::new(parallel))),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn update_settings(&self, new_settings: Settings) {
        let parallel = new_settings.parallel_downloads.max(1);
        *self.settings.lock().unwrap() = new_settings;
        *self.sem.lock().unwrap() = Arc::new(Semaphore::new(parallel));
    }

    pub fn enqueue_http(self: &Arc<Self>, req: EnqueueHttpRequest) -> u64 {
        let s = self.settings();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let dir = req.dir.unwrap_or_else(|| s.download_dir.clone());
        let conns = req.connections.unwrap_or(s.connections).clamp(1, 64);

        let mut headers = req.headers;
        let has_key = |hs: &[(String, String)], name: &str| {
            hs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
        };
        if let Some(r) = req.referer.filter(|v| !v.is_empty()) {
            if !has_key(&headers, "Referer") {
                headers.push(("Referer".into(), r));
            }
        }
        if let Some(ua) = req.user_agent.filter(|v| !v.is_empty()) {
            if !has_key(&headers, "User-Agent") {
                headers.push(("User-Agent".into(), ua));
            }
        }
        if let Some(c) = req.cookies.filter(|v| !v.is_empty()) {
            if !has_key(&headers, "Cookie") {
                headers.push(("Cookie".into(), c));
            }
        }

        let initial_name = req.filename.clone().unwrap_or_else(|| {
            url::Url::parse(&req.url)
                .ok()
                .and_then(|u| crate::util::filename_from_url(&u))
                .unwrap_or_else(|| "download".into())
        });

        let job = Job {
            url: req.url.clone(),
            dir: Some(dir.clone()),
            filename: req.filename,
            headers,
            connections: Some(conns),
            overwrite: req.overwrite,
            sha256: req.sha256,
        };

        let tracker = ProgressTracker::new();
        {
            let mut items = self.items.lock().unwrap();
            items.push(ManagedItem {
                id,
                url: req.url,
                filename: initial_name,
                dir,
                is_video: false,
                http_job: Some(job),
                video_opts: None,
                status: ItemStatus::Queued,
                error: None,
                tracker,
                last_bytes: 0,
                last_tick: Instant::now(),
                speed_bps: 0.0,
                connections: conns,
                output_path: None,
            });
        }
        self.spawn_item(id);
        id
    }

    pub fn enqueue_video(self: &Arc<Self>, req: EnqueueVideoRequest) -> u64 {
        let s = self.settings();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let dir = req.dir.unwrap_or_else(|| s.download_dir.clone());
        let conns = req.connections.unwrap_or(s.connections).clamp(1, 64);

        let opts = VideoOptions {
            url: req.url.clone(),
            format: req.format,
            audio_only: req.audio_only,
            subtitles: req.subtitles,
            playlist: req.playlist,
            dir: Some(dir.clone()),
            connections: Some(conns),
            speed_limit: None,
        };

        let tracker = ProgressTracker::new();
        {
            let mut items = self.items.lock().unwrap();
            items.push(ManagedItem {
                id,
                url: req.url.clone(),
                filename: format!("[video] {}", req.url),
                dir,
                is_video: true,
                http_job: None,
                video_opts: Some(opts),
                status: ItemStatus::Queued,
                error: None,
                tracker,
                last_bytes: 0,
                last_tick: Instant::now(),
                speed_bps: 0.0,
                connections: conns,
                output_path: None,
            });
        }
        self.spawn_item(id);
        id
    }

    fn spawn_item(self: &Arc<Self>, id: u64) {
        let mgr = Arc::clone(self);
        let sem = self.sem.lock().unwrap().clone();
        self.rt.spawn(async move {
            let _permit = match sem.acquire_owned().await {
                Ok(p) => p,
                Err(_) => return,
            };

            let (is_video, http_job, video_opts, tracker, settings) = {
                let mut items = mgr.items.lock().unwrap();
                let Some(item) = items.iter_mut().find(|i| i.id == id) else {
                    return;
                };
                if item.status == ItemStatus::Paused {
                    return;
                }
                item.tracker = ProgressTracker::new();
                item.status = ItemStatus::Downloading;
                item.error = None;
                item.last_tick = Instant::now();
                (
                    item.is_video,
                    item.http_job.clone(),
                    item.video_opts.clone(),
                    item.tracker.clone(),
                    mgr.settings(),
                )
            };

            let outcome: anyhow::Result<Option<PathBuf>> = if is_video {
                let opts = video_opts.unwrap();
                download_video(&opts, &settings).await.map(|()| None)
            } else {
                let job = http_job.unwrap();
                match Downloader::new(settings) {
                    Ok(dm) => dm
                        .download_tracked(&job, None, Some(tracker.clone()))
                        .await
                        .map(Some),
                    Err(e) => Err(e),
                }
            };

            let mut items = mgr.items.lock().unwrap();
            if let Some(item) = items.iter_mut().find(|i| i.id == id) {
                match outcome {
                    Ok(path) => {
                        item.status = ItemStatus::Completed;
                        item.speed_bps = 0.0;
                        if let Some(p) = path {
                            if let Some(name) =
                                p.file_name().map(|s| s.to_string_lossy().into_owned())
                            {
                                item.filename = name;
                            }
                            item.output_path = Some(p);
                        }
                    }
                    Err(e) => {
                        if tracker.is_cancelled() || item.status == ItemStatus::Paused {
                            item.status = ItemStatus::Paused;
                            item.speed_bps = 0.0;
                        } else {
                            item.status = ItemStatus::Failed;
                            item.speed_bps = 0.0;
                            item.error = Some(format!("{e:#}"));
                        }
                    }
                }
            }
        });
    }

    pub fn pause(&self, id: u64) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(item) = items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        if matches!(item.status, ItemStatus::Queued | ItemStatus::Downloading) {
            item.tracker.cancel();
            item.status = ItemStatus::Paused;
            item.speed_bps = 0.0;
            true
        } else {
            false
        }
    }

    pub fn resume(self: &Arc<Self>, id: u64) -> bool {
        let should_spawn = {
            let mut items = self.items.lock().unwrap();
            let Some(item) = items.iter_mut().find(|i| i.id == id) else {
                return false;
            };
            if matches!(item.status, ItemStatus::Paused | ItemStatus::Failed) {
                item.status = ItemStatus::Queued;
                item.error = None;
                true
            } else {
                false
            }
        };
        if should_spawn {
            self.spawn_item(id);
        }
        should_spawn
    }

    pub fn remove(&self, id: u64) -> bool {
        let mut items = self.items.lock().unwrap();
        if let Some(pos) = items.iter().position(|i| i.id == id) {
            items[pos].tracker.cancel();
            items.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn pause_all(&self) {
        let mut items = self.items.lock().unwrap();
        for item in items.iter_mut() {
            if matches!(item.status, ItemStatus::Queued | ItemStatus::Downloading) {
                item.tracker.cancel();
                item.status = ItemStatus::Paused;
                item.speed_bps = 0.0;
            }
        }
    }

    pub fn resume_all(self: &Arc<Self>) {
        let ids: Vec<u64> = {
            let mut items = self.items.lock().unwrap();
            items
                .iter_mut()
                .filter(|i| matches!(i.status, ItemStatus::Paused | ItemStatus::Failed))
                .map(|i| {
                    i.status = ItemStatus::Queued;
                    i.error = None;
                    i.id
                })
                .collect()
        };
        for id in ids {
            self.spawn_item(id);
        }
    }

    pub fn clear_completed(&self) {
        let mut items = self.items.lock().unwrap();
        items.retain(|i| i.status != ItemStatus::Completed);
    }

    pub fn snapshot(&self) -> Vec<DownloadDto> {
        let mut items = self.items.lock().unwrap();
        let now = Instant::now();
        let mut out = Vec::with_capacity(items.len());
        for item in items.iter_mut() {
            if let Some(name) = item.tracker.filename.lock().unwrap().clone() {
                item.filename = name;
            }
            let downloaded = item.tracker.downloaded.load(Ordering::Relaxed);
            let total = if item.tracker.has_total.load(Ordering::Relaxed) {
                Some(item.tracker.total.load(Ordering::Relaxed))
            } else {
                None
            };
            if item.status == ItemStatus::Downloading {
                let dt = now.duration_since(item.last_tick).as_secs_f64();
                if dt >= 0.25 {
                    let delta = downloaded.saturating_sub(item.last_bytes) as f64;
                    let inst = delta / dt;
                    item.speed_bps = if item.speed_bps == 0.0 {
                        inst
                    } else {
                        item.speed_bps * 0.6 + inst * 0.4
                    };
                    item.last_bytes = downloaded;
                    item.last_tick = now;
                }
            }
            out.push(DownloadDto {
                id: item.id,
                url: item.url.clone(),
                filename: item.filename.clone(),
                dir: item.dir.clone(),
                is_video: item.is_video,
                status: item.status.clone(),
                error: item.error.clone(),
                downloaded,
                total,
                speed_bps: item.speed_bps,
                connections: item.connections,
                output_path: item.output_path.clone(),
            });
        }
        out
    }

    pub fn counts(&self) -> HashMap<&'static str, usize> {
        let items = self.items.lock().unwrap();
        let mut map = HashMap::new();
        map.insert("total", items.len());
        map.insert(
            "active",
            items
                .iter()
                .filter(|i| matches!(i.status, ItemStatus::Queued | ItemStatus::Downloading))
                .count(),
        );
        map
    }
}
