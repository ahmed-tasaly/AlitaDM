//! Desktop GUI for AlitaDM (built with egui/eframe).

use crate::config::Settings;
use crate::manager::{
    DownloadDto, DownloadManager, EnqueueHttpRequest, EnqueueVideoRequest, ItemStatus,
};
use crate::server;
use crate::util::{format_bytes, parse_size};
use anyhow::Result;
use eframe::egui::{self, Color32, RichText, Vec2};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[derive(PartialEq, Eq)]
enum Tab {
    Downloads,
    Settings,
    About,
}

pub fn run_gui(settings: Settings) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let port = settings.bridge_port;
    let mgr = DownloadManager::new(rt.handle().clone(), settings.clone());

    // Start the browser-extension bridge in the background.
    let bridge_mgr = Arc::clone(&mgr);
    rt.spawn(async move {
        if let Err(e) = server::serve(bridge_mgr, port).await {
            tracing::warn!("bridge server on port {port} stopped: {e:#}");
        }
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 660.0])
            .with_min_inner_size([720.0, 480.0])
            .with_title(format!("AlitaDM v{}", env!("CARGO_PKG_VERSION"))),
        ..Default::default()
    };

    eframe::run_native(
        "AlitaDM",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(AlitaApp {
                _rt: rt,
                mgr,
                tab: Tab::Downloads,
                dark_mode: true,
                bridge_port: port,
                url_input: String::new(),
                filename_input: String::new(),
                sha256_input: String::new(),
                dir_input: settings.download_dir.to_string_lossy().into_owned(),
                connections_input: settings.connections,
                is_video: false,
                video_format: String::new(),
                audio_only: false,
                subtitles: false,
                playlist: false,
                show_advanced: false,
                filter: String::new(),
                status_msg: None,
                draft: SettingsDraft::from_settings(&settings),
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI error: {e}"))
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
    _rt: tokio::runtime::Runtime,
    mgr: Arc<DownloadManager>,
    tab: Tab,
    dark_mode: bool,
    bridge_port: u16,
    url_input: String,
    filename_input: String,
    sha256_input: String,
    dir_input: String,
    connections_input: usize,
    is_video: bool,
    video_format: String,
    audio_only: bool,
    subtitles: bool,
    playlist: bool,
    show_advanced: bool,
    filter: String,
    status_msg: Option<(String, bool)>,
    draft: SettingsDraft,
}

impl AlitaApp {
    fn submit_download(&mut self) {
        let url = self.url_input.trim().to_string();
        if url.is_empty() {
            self.status_msg = Some(("Please enter a URL.".into(), true));
            return;
        }
        let dir = (!self.dir_input.trim().is_empty()).then(|| self.dir_input.trim().into());
        if self.is_video {
            self.mgr.enqueue_video(EnqueueVideoRequest {
                url,
                format: (!self.video_format.trim().is_empty())
                    .then(|| self.video_format.trim().to_string()),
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
                overwrite: false,
                headers: vec![],
                referer: None,
                user_agent: None,
                cookies: None,
            });
        }
        self.url_input.clear();
        self.filename_input.clear();
        self.sha256_input.clear();
        self.status_msg = Some(("Download queued.".into(), false));
    }

    fn render_downloads(&mut self, ui: &mut egui::Ui) {
        // Add-download card
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("URL:").strong());
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.url_input)
                        .hint_text("https://example.com/file.iso or video URL...")
                        .desired_width(ui.available_width() - 180.0),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.submit_download();
                }
                ui.checkbox(&mut self.is_video, "Video (yt-dlp)");
                if ui.button(RichText::new("Download").strong()).clicked() {
                    self.submit_download();
                }
            });

            ui.horizontal(|ui| {
                ui.label("Save to:");
                ui.add(egui::TextEdit::singleline(&mut self.dir_input).desired_width(260.0));
                ui.label("Connections:");
                ui.add(egui::DragValue::new(&mut self.connections_input).range(1..=64));
                ui.toggle_value(&mut self.show_advanced, "Options");
            });

            if self.show_advanced {
                ui.separator();
                if self.is_video {
                    ui.horizontal(|ui| {
                        ui.label("Format:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.video_format)
                                .hint_text("bestvideo+bestaudio/best")
                                .desired_width(220.0),
                        );
                        ui.checkbox(&mut self.audio_only, "Audio only (mp3)");
                        ui.checkbox(&mut self.subtitles, "Subtitles");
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
                        ui.label("SHA-256:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.sha256_input)
                                .hint_text("optional")
                                .desired_width(260.0),
                        );
                    });
                }
            }
        });

        ui.add_space(6.0);

        // Toolbar
        ui.horizontal(|ui| {
            if ui.button("Pause All").clicked() {
                self.mgr.pause_all();
            }
            if ui.button("Resume All").clicked() {
                self.mgr.resume_all();
            }
            if ui.button("Clear Completed").clicked() {
                self.mgr.clear_completed();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("Filter downloads...")
                        .desired_width(180.0),
                );
            });
        });

        ui.separator();

        // List
        let items = self.mgr.snapshot();
        let query = self.filter.trim().to_ascii_lowercase();
        let filtered: Vec<DownloadDto> = items
            .into_iter()
            .filter(|i| {
                query.is_empty()
                    || i.filename.to_ascii_lowercase().contains(&query)
                    || i.url.to_ascii_lowercase().contains(&query)
            })
            .collect();

        if filtered.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("No downloads yet. Paste a URL above or send one from the browser extension.")
                        .color(Color32::GRAY),
                );
            });
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            for item in filtered {
                self.render_item(ui, &item);
                ui.add_space(4.0);
            }
        });
    }

    fn render_item(&self, ui: &mut egui::Ui, item: &DownloadDto) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (badge, color) = match item.status {
                    ItemStatus::Queued => ("QUEUED", Color32::from_rgb(180, 180, 80)),
                    ItemStatus::Downloading => ("DOWNLOADING", Color32::from_rgb(70, 170, 255)),
                    ItemStatus::Paused => ("PAUSED", Color32::from_rgb(220, 160, 60)),
                    ItemStatus::Completed => ("COMPLETED", Color32::from_rgb(80, 200, 120)),
                    ItemStatus::Failed => ("FAILED", Color32::from_rgb(230, 80, 80)),
                };
                ui.label(RichText::new(format!("[{badge}]")).color(color).strong());
                ui.label(RichText::new(&item.filename).strong());

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Remove").clicked() {
                        self.mgr.remove(item.id);
                    }
                    if ui.button("Open Folder").clicked() {
                        open_folder(&item.dir);
                    }
                    match item.status {
                        ItemStatus::Queued | ItemStatus::Downloading => {
                            if ui.button("Pause").clicked() {
                                self.mgr.pause(item.id);
                            }
                        }
                        ItemStatus::Paused | ItemStatus::Failed => {
                            let label = if item.status == ItemStatus::Failed {
                                "Retry"
                            } else {
                                "Resume"
                            };
                            if ui.button(label).clicked() {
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
            let text = match item.total {
                Some(t) => format!(
                    "{} / {} ({:.1}%)  •  {}/s  •  {} conn",
                    format_bytes(item.downloaded),
                    format_bytes(t),
                    frac * 100.0,
                    format_bytes(item.speed_bps as u64),
                    item.connections
                ),
                None if item.is_video => format!("yt-dlp ({} conn)", item.connections),
                None => format!(
                    "{}  •  {}/s",
                    format_bytes(item.downloaded),
                    format_bytes(item.speed_bps as u64)
                ),
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(text)
                    .desired_width(ui.available_width()),
            );

            if let Some(err) = &item.error {
                ui.label(
                    RichText::new(err)
                        .small()
                        .color(Color32::from_rgb(230, 90, 90)),
                );
            }
        });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Download directory:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.download_dir).desired_width(360.0),
                );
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
                        .desired_width(360.0),
                );
                ui.end_row();

                ui.label("User-Agent:");
                ui.add(egui::TextEdit::singleline(&mut self.draft.user_agent).desired_width(360.0));
                ui.end_row();

                ui.label("yt-dlp path:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.ytdlp_path)
                        .hint_text("yt-dlp (from PATH)")
                        .desired_width(360.0),
                );
                ui.end_row();

                ui.label("Browser bridge port (restart GUI to change):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.bridge_port).desired_width(100.0),
                );
                ui.end_row();
            });

        ui.add_space(12.0);
        if ui.button("Save Settings").clicked() {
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

    fn render_about(&self, ui: &mut egui::Ui) {
        ui.heading(format!("AlitaDM v{}", env!("CARGO_PKG_VERSION")));
        ui.label("Fast, resumable, multi-connection download manager written in Rust.");
        ui.label("A ground-up rewrite of FireDM, licensed under LGPL-3.0-or-later.");
        ui.add_space(10.0);
        ui.heading("Browser Extension");
        ui.label(format!(
            "The local bridge server is listening on http://127.0.0.1:{}",
            self.bridge_port
        ));
        ui.label("Load the `extension/` folder as an unpacked extension in Chrome/Edge/Brave or as a temporary add-on in Firefox.");
    }
}

impl eframe::App for AlitaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Keep progress & speed bars updating smoothly while downloads are active.
        let counts = self.mgr.counts();
        if counts.get("active").copied().unwrap_or(0) > 0 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("AlitaDM");
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Downloads, "Downloads");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                ui.selectable_value(&mut self.tab, Tab::About, "About");

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_label = if self.dark_mode { "Light" } else { "Dark" };
                    if ui.button(theme_label).clicked() {
                        self.dark_mode = !self.dark_mode;
                        ctx.set_visuals(if self.dark_mode {
                            egui::Visuals::dark()
                        } else {
                            egui::Visuals::light()
                        });
                    }
                    ui.label(
                        RichText::new(format!("Bridge :{}", self.bridge_port))
                            .small()
                            .color(Color32::from_rgb(80, 200, 120)),
                    );
                });
            });
        });

        if let Some((msg, is_err)) = &self.status_msg {
            egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
                let color = if *is_err {
                    Color32::from_rgb(230, 90, 90)
                } else {
                    Color32::from_rgb(80, 200, 120)
                };
                ui.label(RichText::new(msg).color(color));
            });
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            match self.tab {
                Tab::Downloads => self.render_downloads(ui),
                Tab::Settings => self.render_settings(ui),
                Tab::About => self.render_about(ui),
            }
        });
    }
}

fn open_folder(dir: &Path) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(dir).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

// Keep Vec2 imported for future sizing tweaks without unused warning if unneeded.
const _: fn() -> Vec2 = || Vec2::ZERO;
