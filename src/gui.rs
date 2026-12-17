//! Desktop GUI for AlitaDM (built with egui/eframe).

use crate::config::Settings;
use crate::engine::{Downloader, Job};
use crate::manager::{
    DownloadDto, DownloadManager, EnqueueHttpRequest, EnqueueVideoRequest, ItemStatus,
};
use crate::probe::ProbeInfo;
use crate::server;
use crate::util::{format_bytes, parse_size};
use crate::video::{probe_video, VideoInfo};
use anyhow::Result;
use eframe::egui::{
    self, Align, Color32, FontId, Layout, Pos2, RichText, Rounding, Stroke, TextStyle, Vec2,
};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(PartialEq, Eq, Clone, Copy)]
enum NavSection {
    All,
    Active,
    Completed,
    Paused,
    Failed,
    Videos,
    Settings,
    Extension,
    About,
}

enum ProbeResult {
    Idle,
    Probing,
    Http(ProbeInfo),
    Video(VideoInfo),
    Error(String),
}

pub fn run_gui(settings: Settings) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let port = settings.bridge_port;
    let mgr = DownloadManager::new(rt.handle().clone(), settings.clone());

    let bridge_mgr = Arc::clone(&mgr);
    rt.spawn(async move {
        if let Err(e) = server::serve(bridge_mgr, port).await {
            tracing::warn!("bridge server on port {port} stopped: {e:#}");
        }
    });

    let icon = build_app_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([820.0, 540.0])
            .with_title(format!("AlitaDM v{}", env!("CARGO_PKG_VERSION")))
            .with_icon(icon),
        ..Default::default()
    };

    eframe::run_native(
        "AlitaDM",
        options,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx, true);
            Ok(Box::new(AlitaApp {
                rt,
                mgr,
                nav: NavSection::All,
                dark_mode: true,
                bridge_port: port,
                show_add_modal: false,
                show_batch_modal: false,
                selected_id: None,
                url_input: String::new(),
                filename_input: String::new(),
                sha256_input: String::new(),
                dir_input: settings.download_dir.to_string_lossy().into_owned(),
                connections_input: settings.connections,
                overwrite_input: false,
                is_video: false,
                selected_format_idx: 0,
                video_format_custom: String::new(),
                audio_only: false,
                subtitles: false,
                playlist: false,
                probe_state: Arc::new(Mutex::new(ProbeResult::Idle)),
                batch_urls: String::new(),
                filter: String::new(),
                status_msg: None,
                draft: SettingsDraft::from_settings(&settings),
                speed_history: VecDeque::from(vec![0.0; 60]),
                last_speed_sample: Instant::now(),
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI error: {e}"))
}

fn build_app_icon() -> egui::IconData {
    let size = 64u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 / 2.0;
    let r = size as f32 * 0.45;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;
            if dist <= r {
                // Indigo-blue gradient circle with crisp white down arrow
                let in_shaft = dx.abs() <= 4.0 && (-14.0..=10.0).contains(&dy);
                let in_head = (2.0..=16.0).contains(&dy) && dx.abs() <= (16.0 - dy) * 1.1;
                let in_bar = (18.0..=22.0).contains(&dy) && dx.abs() <= 14.0;
                if in_shaft || in_head || in_bar {
                    rgba[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
                } else {
                    rgba[idx..idx + 4].copy_from_slice(&[59, 130, 246, 255]);
                }
            } else {
                rgba[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

fn apply_theme(ctx: &egui::Context, dark: bool) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(20.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(12.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.5));

    let mut visuals = if dark {
        let mut v = egui::Visuals::dark();
        v.panel_fill = Color32::from_rgb(15, 23, 42);
        v.window_fill = Color32::from_rgb(20, 29, 49);
        v.extreme_bg_color = Color32::from_rgb(10, 15, 28);
        v.widgets.noninteractive.bg_fill = Color32::from_rgb(30, 41, 59);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(51, 65, 85));
        v.widgets.inactive.bg_fill = Color32::from_rgb(38, 50, 72);
        v.widgets.hovered.bg_fill = Color32::from_rgb(51, 65, 92);
        v.widgets.active.bg_fill = Color32::from_rgb(59, 130, 246);
        v.selection.bg_fill = Color32::from_rgb(37, 99, 235);
        v
    } else {
        let mut v = egui::Visuals::light();
        v.panel_fill = Color32::from_rgb(241, 245, 249);
        v.window_fill = Color32::from_rgb(255, 255, 255);
        v.widgets.noninteractive.bg_fill = Color32::from_rgb(255, 255, 255);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(203, 213, 225));
        v.selection.bg_fill = Color32::from_rgb(37, 99, 235);
        v
    };
    visuals.window_rounding = Rounding::same(10.0);
    visuals.widgets.noninteractive.rounding = Rounding::same(8.0);
    visuals.widgets.inactive.rounding = Rounding::same(6.0);
    visuals.widgets.hovered.rounding = Rounding::same(6.0);
    visuals.widgets.active.rounding = Rounding::same(6.0);

    style.visuals = visuals;
    ctx.set_style(style);
}

struct SettingsDraft {
    download_dir: String,
    connections: usize,
    parallel_downloads: usize,
    speed_limit: String,
    retries: u32,
    timeout_secs: u64,
    proxy: String,
    user_agent: String,
    ytdlp_path: String,
    bridge_port: String,
}

impl SettingsDraft {
    fn from_settings(s: &Settings) -> Self {
        Self {
            download_dir: s.download_dir.to_string_lossy().into_owned(),
            connections: s.connections,
            parallel_downloads: s.parallel_downloads,
            speed_limit: if s.speed_limit == 0 {
                "0".into()
            } else {
                format_bytes(s.speed_limit)
            },
            retries: s.retries,
            timeout_secs: s.timeout_secs,
            proxy: s.proxy.clone().unwrap_or_default(),
            user_agent: s.user_agent.clone(),
            ytdlp_path: s.ytdlp_path.clone().unwrap_or_default(),
            bridge_port: s.bridge_port.to_string(),
        }
    }

    fn to_settings(&self, base: &Settings) -> Result<Settings> {
        let mut s = base.clone();
        s.download_dir = self.download_dir.trim().into();
        s.connections = self.connections.clamp(1, 64);
        s.parallel_downloads = self.parallel_downloads.clamp(1, 32);
        s.speed_limit = parse_size(&self.speed_limit)?;
        s.retries = self.retries;
        s.timeout_secs = self.timeout_secs.max(1);
        s.proxy = (!self.proxy.trim().is_empty()).then(|| self.proxy.trim().to_string());
        s.user_agent = self.user_agent.trim().to_string();
        s.ytdlp_path =
            (!self.ytdlp_path.trim().is_empty()).then(|| self.ytdlp_path.trim().to_string());
        s.bridge_port = self.bridge_port.trim().parse()?;
        Ok(s)
    }
}

struct AlitaApp {
    rt: tokio::runtime::Runtime,
    mgr: Arc<DownloadManager>,
    nav: NavSection,
    dark_mode: bool,
    bridge_port: u16,
    show_add_modal: bool,
    show_batch_modal: bool,
    selected_id: Option<u64>,
    url_input: String,
    filename_input: String,
    sha256_input: String,
    dir_input: String,
    connections_input: usize,
    overwrite_input: bool,
    is_video: bool,
    selected_format_idx: usize,
    video_format_custom: String,
    audio_only: bool,
    subtitles: bool,
    playlist: bool,
    probe_state: Arc<Mutex<ProbeResult>>,
    batch_urls: String,
    filter: String,
    status_msg: Option<(String, bool)>,
    draft: SettingsDraft,
    speed_history: VecDeque<f64>,
    last_speed_sample: Instant,
}

impl AlitaApp {
    fn trigger_probe(&mut self, ctx: &egui::Context) {
        let url = self.url_input.trim().to_string();
        if url.is_empty() {
            *self.probe_state.lock().unwrap() = ProbeResult::Error("Enter a URL first.".into());
            return;
        }
        *self.probe_state.lock().unwrap() = ProbeResult::Probing;
        let state = Arc::clone(&self.probe_state);
        let settings = self.mgr.settings();
        let is_video = self.is_video;
        let ctx = ctx.clone();

        self.rt.spawn(async move {
            let res = if is_video {
                probe_video(&url, &settings).await.map(ProbeResult::Video)
            } else {
                match Downloader::new(settings) {
                    Ok(dm) => dm.probe(&Job::new(url)).await.map(ProbeResult::Http),
                    Err(e) => Err(e),
                }
            };
            *state.lock().unwrap() = match res {
                Ok(v) => v,
                Err(e) => ProbeResult::Error(format!("{e:#}")),
            };
            ctx.request_repaint();
        });
    }

    fn submit_download(&mut self) {
        let url = self.url_input.trim().to_string();
        if url.is_empty() {
            self.status_msg = Some(("Please enter a URL.".into(), true));
            return;
        }
        let dir = (!self.dir_input.trim().is_empty()).then(|| self.dir_input.trim().into());
        if self.is_video {
            let fmt = if !self.video_format_custom.trim().is_empty() {
                Some(self.video_format_custom.trim().to_string())
            } else if let ProbeResult::Video(info) = &*self.probe_state.lock().unwrap() {
                if self.selected_format_idx > 0 {
                    info.formats
                        .get(self.selected_format_idx - 1)
                        .map(|f| f.format_id.clone())
                } else {
                    None
                }
            } else {
                None
            };
            self.mgr.enqueue_video(EnqueueVideoRequest {
                url,
                format: fmt,
                audio_only: self.audio_only,
                subtitles: self.subtitles,
                playlist: self.playlist,
                dir,
                connections: Some(self.connections_input),
            });
        } else {
            self.mgr.enqueue_http(EnqueueHttpRequest {
                url,
                filename: (!self.filename_input.trim().is_empty())
                    .then(|| self.filename_input.trim().to_string()),
                dir,
                connections: Some(self.connections_input),
                sha256: (!self.sha256_input.trim().is_empty())
                    .then(|| self.sha256_input.trim().to_string()),
                overwrite: self.overwrite_input,
                headers: vec![],
                referer: None,
                user_agent: None,
                cookies: None,
            });
        }
        self.url_input.clear();
        self.filename_input.clear();
        self.sha256_input.clear();
        *self.probe_state.lock().unwrap() = ProbeResult::Idle;
        self.show_add_modal = false;
        self.status_msg = Some(("Download queued.".into(), false));
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let counts = self.mgr.counts();
        let total = counts.get("total").copied().unwrap_or(0);
        let active = counts.get("active").copied().unwrap_or(0);
        let completed = counts.get("completed").copied().unwrap_or(0);
        let paused = counts.get("paused").copied().unwrap_or(0);
        let failed = counts.get("failed").copied().unwrap_or(0);
        let videos = counts.get("video").copied().unwrap_or(0);

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("AlitaDM").heading().strong());
            ui.label(
                RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .small()
                    .color(Color32::GRAY),
            );
        });
        ui.separator();

        ui.label(RichText::new("DOWNLOADS").small().color(Color32::GRAY));
        nav_button(ui, &mut self.nav, NavSection::All, format!("All ({total})"));
        nav_button(
            ui,
            &mut self.nav,
            NavSection::Active,
            format!("Active ({active})"),
        );
        nav_button(
            ui,
            &mut self.nav,
            NavSection::Completed,
            format!("Completed ({completed})"),
        );
        nav_button(
            ui,
            &mut self.nav,
            NavSection::Paused,
            format!("Paused ({paused})"),
        );
        nav_button(
            ui,
            &mut self.nav,
            NavSection::Failed,
            format!("Failed ({failed})"),
        );
        nav_button(
            ui,
            &mut self.nav,
            NavSection::Videos,
            format!("Videos ({videos})"),
        );

        ui.add_space(8.0);
        ui.separator();
        ui.label(RichText::new("SYSTEM").small().color(Color32::GRAY));
        nav_button(ui, &mut self.nav, NavSection::Settings, "Settings".into());
        nav_button(
            ui,
            &mut self.nav,
            NavSection::Extension,
            "Browser Extension".into(),
        );
        nav_button(ui, &mut self.nav, NavSection::About, "About".into());

        // Bottom live telemetry & speed sparkline
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(4.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                let speed = self.mgr.total_speed_bps() as u64;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Speed:").small().color(Color32::GRAY));
                    ui.label(
                        RichText::new(format!("{}/s", format_bytes(speed)))
                            .small()
                            .strong(),
                    );
                });
                draw_sparkline(ui, &self.speed_history);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Bridge 127.0.0.1:{}", self.bridge_port))
                            .small()
                            .color(Color32::from_rgb(74, 222, 128)),
                    );
                });
            });
            let theme_lbl = if self.dark_mode {
                "Switch to Light"
            } else {
                "Switch to Dark"
            };
            if ui.button(theme_lbl).clicked() {
                self.dark_mode = !self.dark_mode;
                apply_theme(ctx, self.dark_mode);
            }
        });
    }

    fn render_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .button(
                    RichText::new("+ Add Download")
                        .strong()
                        .color(Color32::WHITE),
                )
                .clicked()
            {
                self.show_add_modal = true;
            }
            if ui.button("Batch Import").clicked() {
                self.show_batch_modal = true;
            }
            ui.separator();
            if ui.button("Pause All").clicked() {
                self.mgr.pause_all();
            }
            if ui.button("Resume All").clicked() {
                self.mgr.resume_all();
            }
            if ui.button("Clear Completed").clicked() {
                self.mgr.clear_completed();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("Search filename or URL...")
                        .desired_width(210.0),
                );
            });
        });
    }

    fn render_downloads(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        self.render_toolbar(ui);
        ui.separator();

        let items = self.mgr.snapshot();
        let query = self.filter.trim().to_ascii_lowercase();
        let filtered: Vec<DownloadDto> = items
            .into_iter()
            .filter(|i| {
                let nav_match = match self.nav {
                    NavSection::All => true,
                    NavSection::Active => {
                        matches!(i.status, ItemStatus::Queued | ItemStatus::Downloading)
                    }
                    NavSection::Completed => i.status == ItemStatus::Completed,
                    NavSection::Paused => i.status == ItemStatus::Paused,
                    NavSection::Failed => i.status == ItemStatus::Failed,
                    NavSection::Videos => i.is_video,
                    _ => true,
                };
                nav_match
                    && (query.is_empty()
                        || i.filename.to_ascii_lowercase().contains(&query)
                        || i.url.to_ascii_lowercase().contains(&query))
            })
            .collect();

        if filtered.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.label(
                        RichText::new("No downloads in this view.")
                            .size(16.0)
                            .color(Color32::GRAY),
                    );
                    ui.label(
                        RichText::new(
                            "Click '+ Add Download' or send links from the browser extension.",
                        )
                        .small()
                        .color(Color32::GRAY),
                    );
                });
            });
            return;
        }

        let selected_dto = self
            .selected_id
            .and_then(|sid| filtered.iter().find(|i| i.id == sid).cloned());

        let list_height = if selected_dto.is_some() {
            (ui.available_height() - 175.0).max(160.0)
        } else {
            ui.available_height()
        };

        egui::ScrollArea::vertical()
            .max_height(list_height)
            .show(ui, |ui| {
                for item in &filtered {
                    self.render_item(ctx, ui, item);
                    ui.add_space(5.0);
                }
            });

        if let Some(sel) = selected_dto {
            ui.separator();
            self.render_inspector(ui, &sel);
        }
    }

    fn render_item(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, item: &DownloadDto) {
        let is_selected = self.selected_id == Some(item.id);
        let mut frame = egui::Frame::group(ui.style());
        if is_selected {
            frame.stroke = Stroke::new(1.5_f32, Color32::from_rgb(59, 130, 246));
        }

        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                let (badge, color) = status_badge(&item.status);
                ui.label(
                    RichText::new(format!("[{badge}]"))
                        .color(color)
                        .strong()
                        .small(),
                );
                if ui
                    .selectable_label(is_selected, RichText::new(&item.filename).strong())
                    .clicked()
                {
                    self.selected_id = if is_selected { None } else { Some(item.id) };
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Del+File").clicked() {
                        self.mgr.remove_with_file(item.id, true);
                    }
                    if ui.small_button("Remove").clicked() {
                        self.mgr.remove(item.id);
                    }
                    if ui.small_button("Copy URL").clicked() {
                        ctx.copy_text(item.url.clone());
                        self.status_msg = Some(("URL copied to clipboard.".into(), false));
                    }
                    if ui.small_button("Folder").clicked() {
                        open_path(&item.dir);
                    }
                    if item.status == ItemStatus::Completed {
                        if let Some(out) = &item.output_path {
                            if ui.small_button("Open").clicked() {
                                open_path(out);
                            }
                        }
                    }
                    match item.status {
                        ItemStatus::Queued | ItemStatus::Downloading => {
                            if ui.small_button("Pause").clicked() {
                                self.mgr.pause(item.id);
                            }
                        }
                        ItemStatus::Paused | ItemStatus::Failed => {
                            let label = if item.status == ItemStatus::Failed {
                                "Retry"
                            } else {
                                "Resume"
                            };
                            if ui.small_button(label).clicked() {
                                self.mgr.resume(item.id);
                            }
                        }
                        ItemStatus::Completed => {}
                    }
                });
            });

            ui.label(RichText::new(&item.url).small().color(Color32::GRAY));

            let frac = match item.total {
                Some(t) if t > 0 => (item.downloaded as f32 / t as f32).clamp(0.0, 1.0),
                _ if item.status == ItemStatus::Completed => 1.0,
                _ => 0.0,
            };
            let eta = item
                .eta_secs
                .map(|s| format!("  •  ETA {}", format_eta(s)))
                .unwrap_or_default();
            let text = match item.total {
                Some(t) => format!(
                    "{} / {} ({:.1}%)  •  {}/s{}  •  {} conn",
                    format_bytes(item.downloaded),
                    format_bytes(t),
                    frac * 100.0,
                    format_bytes(item.speed_bps as u64),
                    eta,
                    item.connections
                ),
                None if item.is_video => format!(
                    "yt-dlp • {} downloaded ({} conn)",
                    format_bytes(item.downloaded),
                    item.connections
                ),
                None => format!(
                    "{}  •  {}/s",
                    format_bytes(item.downloaded),
                    format_bytes(item.speed_bps as u64)
                ),
            };
            let bar = egui::ProgressBar::new(frac)
                .text(text)
                .desired_width(ui.available_width());
            ui.add(bar);

            if let Some(err) = &item.error {
                ui.label(
                    RichText::new(err)
                        .small()
                        .color(Color32::from_rgb(248, 113, 113)),
                );
            }
        });
    }

    fn render_inspector(&self, ui: &mut egui::Ui, item: &DownloadDto) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Details & Segments").strong());
                ui.label(
                    RichText::new(format!("Save dir: {}", item.dir.display()))
                        .small()
                        .color(Color32::GRAY),
                );
            });
            if item.segments.is_empty() {
                ui.label(
                    RichText::new("Single-stream or completed transfer (no active segment map).")
                        .small()
                        .color(Color32::GRAY),
                );
            } else {
                ui.label(RichText::new(format!("{} segments:", item.segments.len())).small());
                egui::ScrollArea::vertical()
                    .max_height(95.0)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (idx, (start, end, done)) in item.segments.iter().enumerate() {
                                let len = end.saturating_sub(*start) + 1;
                                let pct = if len > 0 {
                                    (*done as f32 / len as f32).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                ui.add(
                                    egui::ProgressBar::new(pct)
                                        .desired_width(110.0)
                                        .text(format!("#{} {:.0}%", idx + 1, pct * 100.0)),
                                );
                            }
                        });
                    });
            }
        });
    }

    fn render_add_modal(&mut self, ctx: &egui::Context) {
        if !self.show_add_modal {
            return;
        }
        let mut open = self.show_add_modal;
        egui::Window::new("Add Download")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("URL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.url_input)
                            .hint_text("https://example.com/file.iso or video URL")
                            .desired_width(355.0),
                    );
                    if ui.button("Paste").clicked() {
                        if let Some(txt) = read_clipboard() {
                            self.url_input = txt.trim().to_string();
                        }
                    }
                    if ui.button("Probe").clicked() {
                        self.trigger_probe(ctx);
                    }
                });

                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.is_video, "Streaming Video (yt-dlp)");
                    ui.label("Connections:");
                    ui.add(egui::Slider::new(&mut self.connections_input, 1..=64));
                });

                // Probe status & video format picker
                let probe_guard = self.probe_state.lock().unwrap();
                match &*probe_guard {
                    ProbeResult::Idle => {}
                    ProbeResult::Probing => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Probing URL...");
                        });
                    }
                    ProbeResult::Http(info) => {
                        ui.label(
                            RichText::new(format!(
                                "Detected: {} • {} • {}",
                                info.filename,
                                info.size.map_or("unknown size".into(), format_bytes),
                                if info.accepts_ranges {
                                    "multi-connection"
                                } else {
                                    "single-stream"
                                }
                            ))
                            .small()
                            .color(Color32::from_rgb(74, 222, 128)),
                        );
                    }
                    ProbeResult::Video(info) => {
                        ui.label(
                            RichText::new(format!("Title: {}", info.title))
                                .small()
                                .color(Color32::from_rgb(74, 222, 128)),
                        );
                        let selected_text = if self.selected_format_idx == 0 {
                            "Best automatic".to_string()
                        } else {
                            info.formats
                                .get(self.selected_format_idx - 1)
                                .map(crate::video::VideoFormat::display_label)
                                .unwrap_or_else(|| "Best automatic".into())
                        };
                        egui::ComboBox::from_label("Quality / Format")
                            .selected_text(selected_text)
                            .width(360.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.selected_format_idx,
                                    0,
                                    "Best automatic",
                                );
                                for (i, fmt) in info.formats.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut self.selected_format_idx,
                                        i + 1,
                                        fmt.display_label(),
                                    );
                                }
                            });
                    }
                    ProbeResult::Error(e) => {
                        ui.label(
                            RichText::new(e)
                                .small()
                                .color(Color32::from_rgb(248, 113, 113)),
                        );
                    }
                }
                drop(probe_guard);

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Save to:");
                    ui.add(egui::TextEdit::singleline(&mut self.dir_input).desired_width(360.0));
                    if ui.button("Browse...").clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.dir_input = folder.to_string_lossy().into_owned();
                        }
                    }
                });

                if self.is_video {
                    ui.horizontal(|ui| {
                        ui.label("Custom -f:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.video_format_custom)
                                .hint_text("optional, e.g. bestvideo[height<=1080]+bestaudio/best")
                                .desired_width(240.0),
                        );
                        ui.checkbox(&mut self.audio_only, "MP3");
                        ui.checkbox(&mut self.subtitles, "Subs");
                        ui.checkbox(&mut self.playlist, "Playlist");
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Filename:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.filename_input)
                                .hint_text("auto")
                                .desired_width(180.0),
                        );
                        ui.checkbox(&mut self.overwrite_input, "Overwrite");
                    });
                    ui.horizontal(|ui| {
                        ui.label("SHA-256:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.sha256_input)
                                .hint_text("optional verification hash")
                                .desired_width(380.0),
                        );
                    });
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("Start Download").strong())
                        .clicked()
                    {
                        self.submit_download();
                    }
                    if ui.button("Cancel").clicked() {
                        self.show_add_modal = false;
                    }
                });
            });
        if !open {
            self.show_add_modal = false;
        }
    }

    fn render_batch_modal(&mut self, ctx: &egui::Context) {
        if !self.show_batch_modal {
            return;
        }
        let mut open = self.show_batch_modal;
        egui::Window::new("Batch Import URLs")
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label("Enter one URL per line:");
                egui::ScrollArea::vertical()
                    .max_height(200.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.batch_urls)
                                .desired_rows(8)
                                .desired_width(490.0),
                        );
                    });
                ui.horizontal(|ui| {
                    if ui.button("Load .txt file...").clicked() {
                        if let Some(file) = rfd::FileDialog::new()
                            .add_filter("URL List", &["txt"])
                            .pick_file()
                        {
                            if let Ok(content) = std::fs::read_to_string(file) {
                                self.batch_urls = content;
                            }
                        }
                    }
                    if ui.button(RichText::new("Queue All").strong()).clicked() {
                        let mut count = 0usize;
                        for line in self.batch_urls.lines() {
                            let u = line.trim();
                            if !u.is_empty() && !u.starts_with('#') {
                                self.mgr.enqueue_http(EnqueueHttpRequest {
                                    url: u.to_string(),
                                    filename: None,
                                    dir: (!self.dir_input.trim().is_empty())
                                        .then(|| self.dir_input.trim().into()),
                                    connections: Some(self.connections_input),
                                    sha256: None,
                                    overwrite: false,
                                    headers: vec![],
                                    referer: None,
                                    user_agent: None,
                                    cookies: None,
                                });
                                count += 1;
                            }
                        }
                        self.batch_urls.clear();
                        self.show_batch_modal = false;
                        self.status_msg = Some((format!("Queued {count} download(s)."), false));
                    }
                });
            });
        if !open {
            self.show_batch_modal = false;
        }
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.separator();
        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label("Default download directory:");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.download_dir)
                            .desired_width(320.0),
                    );
                    if ui.button("Browse...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.draft.download_dir = p.to_string_lossy().into_owned();
                        }
                    }
                });
                ui.end_row();

                ui.label("Connections per download:");
                ui.add(egui::DragValue::new(&mut self.draft.connections).range(1..=64));
                ui.end_row();

                ui.label("Parallel downloads:");
                ui.add(egui::DragValue::new(&mut self.draft.parallel_downloads).range(1..=32));
                ui.end_row();

                ui.label("Global speed limit (0 = unlimited):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.speed_limit).desired_width(180.0),
                );
                ui.end_row();

                ui.label("Retries per segment:");
                ui.add(egui::DragValue::new(&mut self.draft.retries).range(0..=100));
                ui.end_row();

                ui.label("Timeout (seconds):");
                ui.add(egui::DragValue::new(&mut self.draft.timeout_secs).range(5..=600));
                ui.end_row();

                ui.label("Proxy URL:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.proxy)
                        .hint_text("http://... or socks5://...")
                        .desired_width(320.0),
                );
                ui.end_row();

                ui.label("User-Agent:");
                ui.add(egui::TextEdit::singleline(&mut self.draft.user_agent).desired_width(320.0));
                ui.end_row();

                ui.label("yt-dlp executable:");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.ytdlp_path)
                            .hint_text("yt-dlp (from PATH)")
                            .desired_width(320.0),
                    );
                    if ui.button("Browse...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_file() {
                            self.draft.ytdlp_path = p.to_string_lossy().into_owned();
                        }
                    }
                });
                ui.end_row();

                ui.label("Browser bridge port (restart to apply):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.bridge_port).desired_width(100.0),
                );
                ui.end_row();
            });

        ui.add_space(12.0);
        if ui.button(RichText::new("Save Settings").strong()).clicked() {
            let current = self.mgr.settings();
            match self.draft.to_settings(&current).and_then(|s| {
                s.save()?;
                Ok(s)
            }) {
                Ok(s) => {
                    self.dir_input = s.download_dir.to_string_lossy().into_owned();
                    self.connections_input = s.connections;
                    self.mgr.update_settings(s);
                    self.status_msg = Some(("Settings saved.".into(), false));
                }
                Err(e) => {
                    self.status_msg = Some((format!("Invalid settings: {e:#}"), true));
                }
            }
        }
    }

    fn render_extension(&self, ui: &mut egui::Ui) {
        ui.heading("Browser Extension");
        ui.separator();
        ui.label(format!(
            "Local HTTP bridge is active on http://127.0.0.1:{}",
            self.bridge_port
        ));
        ui.add_space(6.0);
        ui.label("1. Chrome / Edge / Brave: open chrome://extensions, enable Developer Mode, click 'Load unpacked', and select the extension/ folder.");
        ui.label("2. Firefox: open about:debugging#/runtime/this-firefox, click 'Load Temporary Add-on...', and select extension/manifest.json.");
        ui.add_space(8.0);
        let ext_dir = Path::new("extension");
        if ext_dir.exists() && ui.button("Open extension/ folder").clicked() {
            open_path(ext_dir);
        }
    }

    fn render_about(&self, ui: &mut egui::Ui) {
        ui.heading(format!("AlitaDM v{}", env!("CARGO_PKG_VERSION")));
        ui.separator();
        ui.label("Fast, resumable, multi-connection download manager written in Rust.");
        ui.label("A ground-up rewrite of FireDM, licensed under LGPL-3.0-or-later.");
        ui.add_space(6.0);
        ui.label("Repository: https://github.com/ahmed-tasaly/AlitaDM");
    }
}

impl eframe::App for AlitaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let counts = self.mgr.counts();
        let active = counts.get("active").copied().unwrap_or(0);
        if active > 0 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.last_speed_sample.elapsed() >= Duration::from_millis(500) {
            self.last_speed_sample = Instant::now();
            self.speed_history.pop_front();
            self.speed_history.push_back(self.mgr.total_speed_bps());
        }

        egui::SidePanel::left("sidebar")
            .default_width(210.0)
            .resizable(false)
            .show(ctx, |ui| self.render_sidebar(ctx, ui));

        if let Some((msg, is_err)) = &self.status_msg {
            egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
                let color = if *is_err {
                    Color32::from_rgb(248, 113, 113)
                } else {
                    Color32::from_rgb(74, 222, 128)
                };
                ui.label(RichText::new(msg).small().color(color));
            });
        }

        egui::CentralPanel::default().show(ctx, |ui| match self.nav {
            NavSection::Settings => self.render_settings(ui),
            NavSection::Extension => self.render_extension(ui),
            NavSection::About => self.render_about(ui),
            _ => self.render_downloads(ctx, ui),
        });

        self.render_add_modal(ctx);
        self.render_batch_modal(ctx);
    }
}

fn nav_button(ui: &mut egui::Ui, current: &mut NavSection, target: NavSection, label: String) {
    let selected = *current == target;
    if ui.selectable_label(selected, label).clicked() {
        *current = target;
    }
}

fn status_badge(s: &ItemStatus) -> (&'static str, Color32) {
    match s {
        ItemStatus::Queued => ("QUEUED", Color32::from_rgb(250, 204, 21)),
        ItemStatus::Downloading => ("ACTIVE", Color32::from_rgb(96, 165, 250)),
        ItemStatus::Paused => ("PAUSED", Color32::from_rgb(251, 146, 60)),
        ItemStatus::Completed => ("DONE", Color32::from_rgb(74, 222, 128)),
        ItemStatus::Failed => ("FAILED", Color32::from_rgb(248, 113, 113)),
    }
}

fn format_eta(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn draw_sparkline(ui: &mut egui::Ui, samples: &VecDeque<f64>) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, Rounding::same(4.0), Color32::from_rgb(15, 23, 42));
    let max_val = samples.iter().copied().fold(1024.0_f64, f64::max);
    let n = samples.len().max(2);
    let points: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + (i as f32 / (n - 1) as f32) * rect.width();
            let y = rect.bottom() - ((*v / max_val) as f32 * (rect.height() - 4.0)) - 2.0;
            Pos2::new(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(1.5_f32, Color32::from_rgb(59, 130, 246)),
    ));
}

fn open_path(path: &Path) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

fn read_clipboard() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "Get-Clipboard"])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("pbpaste").output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = std::process::Command::new("wl-paste")
            .output()
            .or_else(|_| {
                std::process::Command::new("xclip")
                    .args(["-o", "-selection", "clipboard"])
                    .output()
            })
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
}
