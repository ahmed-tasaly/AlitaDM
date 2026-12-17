//! Shared download queue, persistence & lifecycle manager for the GUI and HTTP bridge.

use crate::config::Settings;
use crate::engine::{Downloader, Job, ProgressTracker};
use crate::video::{download_video_tracked, VideoOptions};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
    pub eta_secs: Option<u64>,
    pub connections: usize,
    pub output_path: Option<PathBuf>,
    pub segments: Vec<(u64, u64, u64)>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedItem {
    id: u64,
    url: String,
    filename: String,
    dir: PathBuf,
    is_video: bool,
    http_job: Option<Job>,
    video_opts: Option<VideoOptions>,
    status: ItemStatus,
    error: Option<String>,
    downloaded: u64,
    total: Option<u64>,
    connections: usize,
    output_path: Option<PathBuf>,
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
    persisted_downloaded: u64,
    persisted_total: Option<u64>,
    last_bytes: u64,
    last_tick: Instant,
    speed_bps: f64,
    connections: usize,
    output_path: Option<PathBuf>,
}

impl ManagedItem {
    fn to_persisted(&self) -> PersistedItem {
        let dl = self
            .tracker
            .downloaded
            .load(Ordering::Relaxed)
            .max(self.persisted_downloaded);
        let tot = if self.tracker.has_total.load(Ordering::Relaxed) {
            Some(self.tracker.total.load(Ordering::Relaxed))
        } else {
            self.persisted_total
        };
        PersistedItem {
            id: self.id,
            url: self.url.clone(),
            filename: self.filename.clone(),
            dir: self.dir.clone(),
            is_video: self.is_video,
            http_job: self.http_job.clone(),
            video_opts: self.video_opts.clone(),
            status: self.status.clone(),
            error: self.error.clone(),
            downloaded: dl,
            total: tot,
            connections: self.connections,
            output_path: self.output_path.clone(),
        }
    }

    fn from_persisted(p: PersistedItem) -> Self {
        let status = match p.status {
            ItemStatus::Queued | ItemStatus::Downloading => ItemStatus::Paused,
            other => other,
        };
        let tracker = ProgressTracker::new();
        tracker.downloaded.store(p.downloaded, Ordering::Relaxed);
        if let Some(t) = p.total {
            tracker.total.store(t, Ordering::Relaxed);
            tracker.has_total.store(true, Ordering::Relaxed);
        }
        Self {
            id: p.id,
            url: p.url,
            filename: p.filename,
            dir: p.dir,
            is_video: p.is_video,
            http_job: p.http_job,
            video_opts: p.video_opts,
            status,
            error: p.error,
            tracker,
            persisted_downloaded: p.downloaded,
            persisted_total: p.total,
            last_bytes: p.downloaded,
            last_tick: Instant::now(),
            speed_bps: 0.0,
            connections: p.connections,
            output_path: p.output_path,
        }
    }
}

pub struct DownloadManager {
    rt: Handle,
    settings: Mutex<Settings>,
    items: Mutex<Vec<ManagedItem>>,
    sem: Mutex<Arc<Semaphore>>,
    next_id: AtomicU64,
    store_path: Option<PathBuf>,
}

impl DownloadManager {
    pub fn default_store_path() -> Option<PathBuf> {
        ProjectDirs::from("", "", "AlitaDM").map(|d| d.data_dir().join("downloads.json"))
    }

    pub fn new(rt: Handle, settings: Settings) -> Arc<Self> {
        Self::new_with_store(rt, settings, Self::default_store_path())
    }

    pub fn new_with_store(
        rt: Handle,
        settings: Settings,
        store_path: Option<PathBuf>,
    ) -> Arc<Self> {
        let parallel = settings.parallel_downloads.max(1);
        let loaded = store_path
            .as_deref()
            .and_then(load_persisted_items)
            .unwrap_or_default();
        let max_id = loaded.iter().map(|i| i.id).max().unwrap_or(0);
        let items: Vec<ManagedItem> = loaded
            .into_iter()
            .map(ManagedItem::from_persisted)
            .collect();

        Arc::new(Self {
            rt,
            settings: Mutex::new(settings),
            items: Mutex::new(items),
            sem: Mutex::new(Arc::new(Semaphore::new(parallel))),
            next_id: AtomicU64::new(max_id + 1),
            store_path,
        })
    }

    fn persist(&self) {
        let Some(path) = &self.store_path else {
            return;
        };
        let list: Vec<PersistedItem> = {
            let items = self.items.lock().unwrap();
            items.iter().map(ManagedItem::to_persisted).collect()
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&list) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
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
                persisted_downloaded: 0,
                persisted_total: None,
                last_bytes: 0,
                last_tick: Instant::now(),
                speed_bps: 0.0,
                connections: conns,
                output_path: None,
            });
        }
        self.persist();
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
                persisted_downloaded: 0,
                persisted_total: None,
                last_bytes: 0,
                last_tick: Instant::now(),
                speed_bps: 0.0,
                connections: conns,
                output_path: None,
            });
        }
        self.persist();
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
                let tracker = ProgressTracker::new();
                tracker
                    .downloaded
                    .store(item.persisted_downloaded, Ordering::Relaxed);
                if let Some(tot) = item.persisted_total {
                    tracker.total.store(tot, Ordering::Relaxed);
                    tracker.has_total.store(true, Ordering::Relaxed);
                }
                item.tracker = tracker;
                item.status = ItemStatus::Downloading;
                item.error = None;
                item.last_bytes = item.persisted_downloaded;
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
                download_video_tracked(&opts, &settings, Some(tracker.clone()))
                    .await
                    .map(|()| None)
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

            {
                let mut items = mgr.items.lock().unwrap();
                if let Some(item) = items.iter_mut().find(|i| i.id == id) {
                    item.persisted_downloaded = tracker.downloaded.load(Ordering::Relaxed);
                    if tracker.has_total.load(Ordering::Relaxed) {
                        item.persisted_total = Some(tracker.total.load(Ordering::Relaxed));
                    }
                    if let Some(resolved) = tracker.filename.lock().unwrap().clone() {
                        item.filename = resolved.clone();
                        if let Some(job) = &mut item.http_job {
                            if job.filename.is_none() {
                                job.filename = Some(resolved);
                            }
                        }
                    }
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
            }
            mgr.persist();
        });
    }

    pub fn pause(&self, id: u64) -> bool {
        let changed = {
            let mut items = self.items.lock().unwrap();
            let Some(item) = items.iter_mut().find(|i| i.id == id) else {
                return false;
            };
            if matches!(item.status, ItemStatus::Queued | ItemStatus::Downloading) {
                item.tracker.cancel();
                item.persisted_downloaded = item.tracker.downloaded.load(Ordering::Relaxed);
                if item.tracker.has_total.load(Ordering::Relaxed) {
                    item.persisted_total = Some(item.tracker.total.load(Ordering::Relaxed));
                }
                item.status = ItemStatus::Paused;
                item.speed_bps = 0.0;
                true
            } else {
                false
            }
        };
        if changed {
            self.persist();
        }
        changed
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
            self.persist();
            self.spawn_item(id);
        }
        should_spawn
    }

    pub fn remove(&self, id: u64) -> bool {
        self.remove_with_file(id, false)
    }

    pub fn remove_with_file(&self, id: u64, delete_disk_file: bool) -> bool {
        let removed = {
            let mut items = self.items.lock().unwrap();
            items.iter().position(|i| i.id == id).map(|pos| {
                items[pos].tracker.cancel();
                items.remove(pos)
            })
        };
        let Some(item) = removed else {
            return false;
        };
        if delete_disk_file {
            if let Some(out) = &item.output_path {
                let _ = std::fs::remove_file(out);
            }
            let target = item.dir.join(&item.filename);
            let mut part_os = target.as_os_str().to_owned();
            part_os.push(".part");
            let _ = std::fs::remove_file(PathBuf::from(part_os));
            let mut state_os = target.as_os_str().to_owned();
            state_os.push(".alitadm");
            let _ = std::fs::remove_file(PathBuf::from(state_os));
        }
        self.persist();
        true
    }

    pub fn pause_all(&self) {
        {
            let mut items = self.items.lock().unwrap();
            for item in items.iter_mut() {
                if matches!(item.status, ItemStatus::Queued | ItemStatus::Downloading) {
                    item.tracker.cancel();
                    item.persisted_downloaded = item.tracker.downloaded.load(Ordering::Relaxed);
                    item.status = ItemStatus::Paused;
                    item.speed_bps = 0.0;
                }
            }
        }
        self.persist();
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
        if !ids.is_empty() {
            self.persist();
            for id in ids {
                self.spawn_item(id);
            }
        }
    }

    pub fn clear_completed(&self) {
        {
            let mut items = self.items.lock().unwrap();
            items.retain(|i| i.status != ItemStatus::Completed);
        }
        self.persist();
    }

    pub fn total_speed_bps(&self) -> f64 {
        let items = self.items.lock().unwrap();
        items
            .iter()
            .filter(|i| i.status == ItemStatus::Downloading)
            .map(|i| i.speed_bps)
            .sum()
    }

    pub fn snapshot(&self) -> Vec<DownloadDto> {
        let mut items = self.items.lock().unwrap();
        let now = Instant::now();
        let mut out = Vec::with_capacity(items.len());
        for item in items.iter_mut() {
            if let Some(name) = item.tracker.filename.lock().unwrap().clone() {
                item.filename = name.clone();
                if let Some(job) = &mut item.http_job {
                    if job.filename.is_none() {
                        job.filename = Some(name);
                    }
                }
            }
            let downloaded = item
                .tracker
                .downloaded
                .load(Ordering::Relaxed)
                .max(item.persisted_downloaded);
            let total = if item.tracker.has_total.load(Ordering::Relaxed) {
                Some(item.tracker.total.load(Ordering::Relaxed))
            } else {
                item.persisted_total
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
            let eta_secs = match (
                item.status == ItemStatus::Downloading,
                total,
                item.speed_bps,
            ) {
                (true, Some(t), sp) if t > downloaded && sp > 1.0 => {
                    Some(((t - downloaded) as f64 / sp) as u64)
                }
                _ => None,
            };
            let segments = item.tracker.segments.lock().unwrap().clone();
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
                eta_secs,
                connections: item.connections,
                output_path: item.output_path.clone(),
                segments,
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
        map.insert(
            "completed",
            items
                .iter()
                .filter(|i| i.status == ItemStatus::Completed)
                .count(),
        );
        map.insert(
            "paused",
            items
                .iter()
                .filter(|i| i.status == ItemStatus::Paused)
                .count(),
        );
        map.insert(
            "failed",
            items
                .iter()
                .filter(|i| i.status == ItemStatus::Failed)
                .count(),
        );
        map.insert("video", items.iter().filter(|i| i.is_video).count());
        map
    }
}

fn load_persisted_items(path: &Path) -> Option<Vec<PersistedItem>> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persistence_roundtrip_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("downloads.json");

        let persisted = vec![
            PersistedItem {
                id: 7,
                url: "https://example.com/a.zip".into(),
                filename: "a.zip".into(),
                dir: dir.path().to_path_buf(),
                is_video: false,
                http_job: Some(Job::new("https://example.com/a.zip")),
                video_opts: None,
                status: ItemStatus::Downloading,
                error: None,
                downloaded: 500,
                total: Some(1000),
                connections: 8,
                output_path: None,
            },
            PersistedItem {
                id: 9,
                url: "https://example.com/b.zip".into(),
                filename: "b.zip".into(),
                dir: dir.path().to_path_buf(),
                is_video: false,
                http_job: Some(Job::new("https://example.com/b.zip")),
                video_opts: None,
                status: ItemStatus::Completed,
                error: None,
                downloaded: 200,
                total: Some(200),
                connections: 4,
                output_path: Some(dir.path().join("b.zip")),
            },
        ];
        std::fs::write(&store, serde_json::to_vec(&persisted).unwrap()).unwrap();

        let mgr = DownloadManager::new_with_store(
            tokio::runtime::Handle::current(),
            Settings::default(),
            Some(store.clone()),
        );
        let snap = mgr.snapshot();
        assert_eq!(snap.len(), 2);
        // Downloading from previous session recovers as Paused
        assert_eq!(snap[0].status, ItemStatus::Paused);
        assert_eq!(snap[0].downloaded, 500);
        assert_eq!(snap[0].total, Some(1000));
        assert_eq!(snap[1].status, ItemStatus::Completed);

        // Next ID continues after max(7, 9) = 10
        let new_id = mgr.next_id.load(Ordering::Relaxed);
        assert_eq!(new_id, 10);
    }
}
