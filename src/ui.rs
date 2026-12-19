//! The window: a quiet library rail, a hero for the selected build, underline
//! tabs, a settings page and a terminal-style output drawer.

use crate::model::{self, Build, BuildOption, BuildValues};
use crate::portwatch::{self, InstallPlan};
use crate::saves::BackupEntry;
use crate::updater::{SelfUpdateInfo, UpdateInfo};
use crate::util;
use crate::Core;
use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, FontId, Margin, RichText, Stroke, TextEdit, TextureHandle,
    TextureOptions,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SPLASH_BYTES: &[u8] = include_bytes!("../splash.png");

// Warm charcoal surfaces, one sunset accent, hairline dividers.
pub const BG: Color32 = Color32::from_rgb(20, 18, 22);
pub const SURFACE: Color32 = Color32::from_rgb(28, 26, 32);
pub const RAISED: Color32 = Color32::from_rgb(35, 33, 40);
pub const HAIRLINE: Color32 = Color32::from_rgb(46, 44, 52);
pub const TEXT: Color32 = Color32::from_rgb(237, 234, 228);
pub const MUTED: Color32 = Color32::from_rgb(154, 150, 160);
pub const ACCENT: Color32 = Color32::from_rgb(255, 107, 94);
pub const AMBER: Color32 = Color32::from_rgb(224, 160, 60);

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
    )
}

fn animate_bool(ctx: &egui::Context, id: egui::Id, value: bool, seconds: f32) -> f32 {
    ctx.animate_bool_with_time_and_easing(id, value, seconds, egui::emath::easing::cubic_out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Play,
    Options,
    Mods,
    Saves,
    Tracker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModSort {
    Trending,
    Stars,
    Recent,
    Name,
}

impl ModSort {
    fn label(self) -> &'static str {
        match self {
            ModSort::Trending => "Trending",
            ModSort::Stars => "Stars",
            ModSort::Recent => "Recent",
            ModSort::Name => "Name",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BuildMeta {
    pub version: String,
    pub path: String,
    pub run_missing: bool,
    pub supports_install: bool,
    pub has_update: bool,
    pub native: bool,
}

#[derive(Clone, Debug)]
pub struct Alert {
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct AddBuildDraft {
    pub path: PathBuf,
    pub name: String,
    pub template: String,
    pub github_url: String,
}

impl AddBuildDraft {
    pub fn empty() -> Self {
        Self {
            path: PathBuf::new(),
            name: String::new(),
            template: String::new(),
            github_url: String::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    SwitchBuild(String),
    Launch,
    DryRun,
    Stop,
    Save,
    CheckSetup,
    InstallCompiler,
    Update,
    ApplyUpdate(UpdateInfo),
    CheckSelfUpdate,
    ApplySelfUpdate(SelfUpdateInfo),
    DownloadBuild {
        build_id: String,
    },
    BackupNow,
    RestorePrompt,
    Restore(PathBuf),
    OpenSaves,
    OpenBuild,
    BrowseGameExe,
    BrowseGameDir,
    BrowsePrefix,
    BrowseSaves,
    BrowseProton,
    BrowseOption(String),
    DrpcToggled(bool),
    AddBuildStart,
    AddBuildPickFolder,
    AddFromGithub(String),
    AddBuildConfirm {
        path: PathBuf,
        name: String,
        template: String,
    },
    OpenUrl(String),
    PortwatchRefresh,
    InstallMod {
        mod_id: String,
        name: String,
        repo: String,
    },
    CancelInstall,
    ConfirmInstall {
        target: String,
    },
    UninstallMod {
        mod_id: String,
        build_id: String,
    },
}

pub struct UiState {
    pub log: String,
    pub status: String,
    pub running: bool,
    pub splash: bool,
    pub splash_started: Option<Instant>,
    pub pid: Arc<Mutex<Option<u32>>>,
    pub splash_tex: Option<TextureHandle>,
    pub protons: Vec<String>,
    pub actions: Vec<Action>,
    pub alert: Option<Alert>,
    pub restore_open: bool,
    pub restore_entries: Vec<BackupEntry>,
    pub restore_confirm: Option<PathBuf>,
    pub pending_update: Option<UpdateInfo>,
    pub pending_self_update: Option<SelfUpdateInfo>,
    pub self_updating: bool,
    pub download_prompt: Option<String>,
    pub downloading_build: Option<String>,
    pub install_prompt: Option<String>,
    pub add_build: Option<AddBuildDraft>,
    pub saves_info: Option<String>,
    pub saves_info_pending: bool,
    pub meta: Option<BuildMeta>,
    pub drpc_stop: Option<Arc<AtomicBool>>,
    pub drpc_active: bool,
    pub pending_launch: bool,
    pub sidebar_collapsed: bool,
    pub show_settings: bool,
    pub tab: Tab,
    pub log_open: bool,
    pub portwatch: Option<portwatch::Snapshot>,
    pub portwatch_error: Option<String>,
    pub portwatch_loading: bool,
    pub mods_query: String,
    pub mods_all_builds: bool,
    pub mods_sort: ModSort,
    pub tracker_query: String,
    pub tracker_mine_only: bool,
    pub installing_mod: Option<String>,
    pub install_plan: Option<InstallPlan>,
    pub install_target: String,
    pub installed: portwatch::InstalledFile,
}

impl UiState {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            log: String::new(),
            status: "Ready".to_string(),
            running: false,
            splash: false,
            splash_started: None,
            pid: Arc::new(Mutex::new(None)),
            splash_tex: load_texture(ctx, "splash", SPLASH_BYTES),
            protons: detect_protons(),
            actions: Vec::new(),
            alert: None,
            restore_open: false,
            restore_entries: Vec::new(),
            restore_confirm: None,
            pending_update: None,
            pending_self_update: None,
            self_updating: false,
            download_prompt: None,
            downloading_build: None,
            install_prompt: None,
            add_build: None,
            saves_info: None,
            saves_info_pending: false,
            meta: None,
            drpc_stop: None,
            drpc_active: false,
            pending_launch: false,
            sidebar_collapsed: false,
            show_settings: false,
            tab: Tab::Play,
            log_open: false,
            portwatch: None,
            portwatch_error: None,
            portwatch_loading: false,
            mods_query: String::new(),
            mods_all_builds: false,
            mods_sort: ModSort::Trending,
            tracker_query: String::new(),
            tracker_mine_only: false,
            installing_mod: None,
            install_plan: None,
            install_target: String::new(),
            installed: portwatch::InstalledFile::default(),
        }
    }

    pub fn push_log(&mut self, line: impl AsRef<str>) {
        let line = line.as_ref();
        self.log.push_str(line.trim_end_matches(['\n', '\r']));
        self.log.push('\n');
        if self.log.len() > 512_000 {
            let keep_from = self.log.len() - 400_000;
            if let Some(index) = self.log[keep_from..].find('\n') {
                self.log.drain(..keep_from + index + 1);
            } else {
                self.log.clear();
            }
        }
    }
}

fn load_texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
}

fn detect_protons() -> Vec<String> {
    let home = model::home_dir();
    let roots = [
        home.join(".local/share/Steam/compatibilitytools.d"),
        home.join(".steam/root/compatibilitytools.d"),
        home.join(".local/share/Steam/steamapps/common"),
        home.join(".steam/root/steamapps/common"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/compatibilitytools.d"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common"),
        PathBuf::from("/usr/share/steam/compatibilitytools.d"),
    ];
    let mut found: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for root in roots {
        let Ok(read_dir) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut entries: Vec<_> = read_dir.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        entries.reverse();
        for path in entries {
            if !path.is_dir() {
                continue;
            }
            let proton = path.join("proton");
            let executable = std::fs::metadata(&proton)
                .map(|metadata| {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        metadata.permissions().mode() & 0o111 != 0
                    }
                    #[cfg(not(unix))]
                    {
                        metadata.is_file()
                    }
                })
                .unwrap_or(false);
            if !executable {
                continue;
            }
            let resolved = path
                .canonicalize()
                .unwrap_or(path)
                .to_string_lossy()
                .into_owned();
            if seen.insert(resolved.clone()) {
                found.push(resolved);
            }
        }
    }
    found
}

pub fn draw(ctx: &egui::Context, core: &mut Core, state: &mut UiState) {
    if state.splash {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG))
            .show(ctx, |ui| {
                draw_splash(ui, state);
            });
        draw_alert(ctx, state);
        return;
    }

    egui::TopBottomPanel::top("header")
        .frame(
            egui::Frame::new()
                .fill(BG)
                .inner_margin(Margin::symmetric(16, 12)),
        )
        .show(ctx, |ui| draw_header(ui, core, state));

    if !state.sidebar_collapsed {
        egui::SidePanel::left("rail")
            .resizable(false)
            .exact_width(216.0)
            .frame(
                egui::Frame::new()
                    .fill(SURFACE)
                    .inner_margin(Margin::symmetric(10, 12)),
            )
            .show(ctx, |ui| draw_rail(ui, core, state));
    }

    let view_target = if state.show_settings { 1.0 } else { 0.0 };
    let view_pos = ctx.animate_value_with_time(egui::Id::new("view-fade"), view_target, 0.26);
    let view_alpha = (1.0 - (view_pos - view_target).abs()).clamp(0.15, 1.0);
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(BG)
                .inner_margin(Margin::symmetric(20, 16)),
        )
        .show(ctx, |ui| {
            ui.multiply_opacity(view_alpha);
            if state.show_settings {
                draw_settings(ui, core, state);
            } else {
                draw_build(ui, core, state);
            }
        });

    draw_alert(ctx, state);
    draw_update(ctx, state);
    draw_self_update(ctx, state);
    draw_download_prompt(ctx, core, state);
    draw_install_prompt(ctx, core, state);
    draw_restore(ctx, core, state);
    draw_add_build(ctx, state);
    draw_install(ctx, state);
}

fn draw_header(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    ui.horizontal(|ui| {
        let toggle = if state.sidebar_collapsed {
            "Show library"
        } else {
            "Hide library"
        };
        if ui
            .add(egui::Button::new(RichText::new(toggle).size(12.0).color(MUTED)).frame(false))
            .clicked()
        {
            state.sidebar_collapsed = !state.sidebar_collapsed;
        }
        ui.add_space(10.0);
        ui.label(RichText::new(crate::APP_NAME).size(15.0).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let running_t = animate_bool(
                ui.ctx(),
                egui::Id::new("status-running"),
                state.running,
                0.3,
            );
            let label = if state.running { "Running" } else { "Idle" };
            ui.label(
                RichText::new(label)
                    .size(12.0)
                    .color(lerp_color(MUTED, ACCENT, running_t)),
            );
            if let Some(build) = core.active_build() {
                ui.label(RichText::new(&build.name).size(12.0).color(MUTED));
                ui.label(RichText::new("/").size(12.0).color(HAIRLINE));
            }
        });
    });
}

fn draw_rail(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    let current = core.settings.current_build.clone();
    for build in &core.builds {
        if core
            .settings
            .hide_legacy_builds
            .iter()
            .any(|id| id == &build.id)
        {
            continue;
        }
        let selected = build.id == current && !state.show_settings;
        let sel_t = animate_bool(
            ui.ctx(),
            egui::Id::new(("rail-sel", build.id.as_str())),
            selected,
            0.24,
        );
        let values = core.values(&build.id);
        let version = model::build_version(build, &values);
        let run_missing = model::build_missing(build, &values);
        let downloading = state.downloading_build.as_deref() == Some(build.id.as_str());

        let frame = egui::Frame::new()
            .fill(with_alpha(RAISED, sel_t))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 8));
        let inner = frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let letter = build
                    .name
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(7),
                    lerp_color(RAISED, Color32::from_rgb(72, 46, 49), sel_t),
                );
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    letter,
                    FontId::proportional(14.0),
                    lerp_color(MUTED, ACCENT, sel_t),
                );
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&build.name).size(13.5).color(TEXT));
                    let sub = if downloading {
                        "downloading...".to_string()
                    } else if run_missing {
                        "not installed".to_string()
                    } else if version.is_empty() {
                        "installed".to_string()
                    } else {
                        version
                    };
                    ui.label(RichText::new(sub).size(11.0).color(if downloading {
                        ACCENT
                    } else if run_missing {
                        AMBER
                    } else {
                        MUTED
                    }));
                });
            });
        });
        let response = inner.response.interact(egui::Sense::click());
        if sel_t > 0.01 {
            let r = response.rect;
            let height = (r.height() - 12.0) * sel_t;
            ui.painter().rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(r.left() - 10.0, r.center().y),
                    egui::vec2(3.0, height),
                ),
                CornerRadius::same(2),
                with_alpha(ACCENT, sel_t),
            );
        }
        let hover_t = animate_bool(
            ui.ctx(),
            egui::Id::new(("rail-hover", build.id.as_str())),
            response.hovered() && !selected,
            0.18,
        );
        if hover_t > 0.01 {
            ui.painter().rect_stroke(
                response.rect,
                CornerRadius::same(8),
                Stroke::new(1.0_f32, with_alpha(HAIRLINE, hover_t)),
                egui::StrokeKind::Middle,
            );
        }
        if response.clicked() && !selected {
            state.show_settings = false;
            state.actions.push(Action::SwitchBuild(build.id.clone()));
        }
        ui.add_space(2.0);
    }

    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.add_space(6.0);
        let settings_selected = state.show_settings;
        let settings_t = animate_bool(
            ui.ctx(),
            egui::Id::new("rail-settings"),
            settings_selected,
            0.24,
        );
        if ui
            .add_sized(
                [ui.available_width(), 32.0],
                egui::Button::new(
                    RichText::new("Settings")
                        .size(13.0)
                        .color(lerp_color(MUTED, TEXT, settings_t)),
                )
                .fill(with_alpha(RAISED, settings_t))
                .corner_radius(CornerRadius::same(8)),
            )
            .clicked()
        {
            state.show_settings = !state.show_settings;
        }
        ui.add_space(4.0);
        if ui
            .add_sized(
                [ui.available_width(), 32.0],
                egui::Button::new(RichText::new("Add build").size(13.0).color(MUTED)).frame(false),
            )
            .clicked()
        {
            state.actions.push(Action::AddBuildStart);
        }
    });
}

fn draw_build(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    let Some(build) = core.active_build().cloned() else {
        ui.label(RichText::new("No builds in the registry.").color(MUTED));
        if ui.button("Open config folder").clicked() {
            let _ = util::open_path(&core.config_dir);
        }
        return;
    };
    let meta = state.meta.clone();
    let run_missing = meta.as_ref().map(|m| m.run_missing).unwrap_or(false);
    let can_download = build.download_available();
    let can_install = build.install_available();
    let downloading = state.downloading_build.as_deref() == Some(build.id.as_str());

    // Hero: title + metadata on the left, primary actions on the right.
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(&build.name).size(26.0).color(TEXT));
            let mut sub = String::new();
            if let Some(m) = &meta {
                if !m.version.is_empty() {
                    sub.push_str(&m.version);
                    sub.push_str("   ");
                }
                sub.push_str(&m.path);
            }
            ui.label(RichText::new(sub).size(12.0).color(MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if state.running {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Stop").size(14.0).color(TEXT))
                            .fill(RAISED)
                            .corner_radius(CornerRadius::same(9))
                            .min_size(egui::vec2(84.0, 38.0)),
                    )
                    .clicked()
                {
                    state.actions.push(Action::Stop);
                }
            } else if run_missing && can_download {
                let label = if downloading {
                    "Downloading..."
                } else {
                    "Download"
                };
                if ui
                    .add_enabled(
                        !downloading,
                        egui::Button::new(
                            RichText::new(label)
                                .size(14.0)
                                .color(Color32::from_rgb(24, 16, 14)),
                        )
                        .fill(ACCENT)
                        .corner_radius(CornerRadius::same(9))
                        .min_size(egui::vec2(120.0, 38.0)),
                    )
                    .clicked()
                {
                    state.log_open = true;
                    state.actions.push(Action::DownloadBuild {
                        build_id: build.id.clone(),
                    });
                }
            } else if run_missing && can_install {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Install...")
                                .size(14.0)
                                .color(Color32::from_rgb(24, 16, 14)),
                        )
                        .fill(ACCENT)
                        .corner_radius(CornerRadius::same(9))
                        .min_size(egui::vec2(120.0, 38.0)),
                    )
                    .clicked()
                {
                    state.install_prompt = Some(build.id.clone());
                }
            } else {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Play")
                                .size(15.0)
                                .color(Color32::from_rgb(24, 16, 14)),
                        )
                        .fill(ACCENT)
                        .corner_radius(CornerRadius::same(9))
                        .min_size(egui::vec2(110.0, 38.0)),
                    )
                    .clicked()
                {
                    state.log_open = true;
                    state.actions.push(Action::Launch);
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Dry run").size(13.0).color(MUTED))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::new(1.0_f32, HAIRLINE))
                            .corner_radius(CornerRadius::same(9))
                            .min_size(egui::vec2(84.0, 38.0)),
                    )
                    .clicked()
                {
                    state.log_open = true;
                    state.actions.push(Action::DryRun);
                }
            }
        });
    });

    if let Some(m) = &meta {
        if m.run_missing {
            ui.add_space(6.0);
            let message = if m.native {
                if can_install {
                    "Not installed. Open the project page to install the runtime, or set the command in builds.json."
                } else {
                    "The runtime command is missing. Install it or fix the command in builds.json."
                }
            } else if can_download {
                "Not installed. Download the newest release here, or set a folder that already has run.sh."
            } else {
                "run.sh is missing. Fix the path or reinstall this build."
            };
            ui.label(RichText::new(message).size(12.0).color(AMBER));
        }
    }

    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(10.0);

    // Underline tabs. One indicator slides between the tab centres.
    ui.horizontal(|ui| {
        let mut underline: Option<(f32, f32, f32)> = None;
        for (tab, label) in [
            (Tab::Play, "Overview"),
            (Tab::Options, "Options"),
            (Tab::Mods, "Mods"),
            (Tab::Saves, "Saves"),
            (Tab::Tracker, "Tracker"),
        ] {
            let selected = state.tab == tab;
            let sel_t = animate_bool(
                ui.ctx(),
                egui::Id::new(("tab-indicator", label)),
                selected,
                0.24,
            );
            let resp = ui.add(
                egui::Button::new(
                    RichText::new(label)
                        .size(13.0)
                        .color(lerp_color(MUTED, TEXT, sel_t)),
                )
                .frame(false),
            );
            if selected {
                underline = Some((
                    resp.rect.center().x,
                    resp.rect.width(),
                    resp.rect.bottom() + 5.0,
                ));
            }
            if resp.clicked() {
                state.tab = tab;
            }
            ui.add_space(18.0);
        }
        if let Some((target_x, target_w, y)) = underline {
            let x =
                ui.ctx()
                    .animate_value_with_time(egui::Id::new("tab-underline-x"), target_x, 0.24);
            let w =
                ui.ctx()
                    .animate_value_with_time(egui::Id::new("tab-underline-w"), target_w, 0.24);
            ui.painter().rect_filled(
                egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(w.max(2.0), 2.0)),
                CornerRadius::ZERO,
                ACCENT,
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Open folder").size(12.0).color(MUTED))
                        .frame(false),
                )
                .clicked()
            {
                state.actions.push(Action::OpenBuild);
            }
        });
    });
    ui.add_space(12.0);

    let values = core.values(&build.id);
    let pw_id = model::portwatch_id(&build, &values);
    draw_portwatch_strip(ui, state, &pw_id);
    ui.add_space(10.0);

    let log_t = animate_bool(
        ui.ctx(),
        egui::Id::new("output-drawer"),
        state.log_open,
        0.26,
    );
    let log_height = 210.0 * log_t;
    let reserved = log_height + 40.0;
    let content_height = (ui.available_height() - reserved).max(160.0);
    let tab_index = match state.tab {
        Tab::Play => 0.0,
        Tab::Options => 1.0,
        Tab::Mods => 2.0,
        Tab::Saves => 3.0,
        Tab::Tracker => 4.0,
    };
    let tab_pos = ui
        .ctx()
        .animate_value_with_time(egui::Id::new("tab-fade"), tab_index, 0.26);
    let tab_alpha = (1.0 - (tab_pos - tab_index).abs()).clamp(0.2, 1.0);
    ui.add_space(8.0 * (1.0 - tab_alpha));

    egui::ScrollArea::vertical()
        .id_salt("tab-scroll")
        .max_height(content_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.multiply_opacity(tab_alpha);
            match state.tab {
                Tab::Play => draw_overview(ui, core, state, &build),
                Tab::Options => draw_options(ui, core, state, &build),
                Tab::Mods => draw_mods(ui, core, state, &build),
                Tab::Saves => draw_saves(ui, core, state),
                Tab::Tracker => draw_tracker(ui, core, state),
            }
        });

    ui.add_space(8.0);
    draw_output(ui, state, log_t);
}

fn hairline(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, HAIRLINE);
}

fn group_title(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(12.0).color(MUTED));
    ui.add_space(6.0);
}

fn truncate(text: &str, max_chars: usize) -> String {
    let clean = text.replace(['\n', '\r'], " ");
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut out: String = clean.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

fn draw_portwatch_strip(ui: &mut egui::Ui, state: &mut UiState, pw_id: &str) {
    let loading = state.portwatch_loading;
    let cached_only = state.portwatch_error.is_some();
    let (exe_line, news_line, alerts, updated) = match state.portwatch.as_ref() {
        Some(snapshot) => {
            let news_line = snapshot.latest_news().map(|news| {
                format!(
                    "{}  {}",
                    portwatch::short_date(&news.date),
                    truncate(&news.title, 120)
                )
            });
            (
                snapshot.exe_line(),
                news_line,
                snapshot.build_alerts(pw_id),
                portwatch::short_date(&snapshot.tracker.updated),
            )
        }
        None => (String::new(), None, Vec::new(), String::new()),
    };
    let error = state.portwatch_error.clone();

    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                let color = if !alerts.is_empty() {
                    AMBER
                } else if state.portwatch.is_some() {
                    ACCENT
                } else {
                    MUTED
                };
                ui.painter().circle_filled(dot.center(), 3.0, color);
                ui.label(RichText::new("PortWatch").size(11.5).color(MUTED));
                if let Some(snapshot) = state.portwatch.as_ref() {
                    let _ = snapshot;
                    ui.label(RichText::new(&exe_line).size(12.5).color(TEXT));
                    if !updated.is_empty() {
                        ui.label(
                            RichText::new(format!("updated {updated}"))
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                } else if loading {
                    ui.label(
                        RichText::new("Loading tracker and mods...")
                            .size(12.5)
                            .color(MUTED),
                    );
                } else if let Some(err) = &error {
                    ui.label(
                        RichText::new(format!("Unavailable: {}", truncate(err, 90)))
                            .size(12.0)
                            .color(AMBER),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Open site").size(11.5).color(MUTED))
                                .frame(false),
                        )
                        .clicked()
                    {
                        state
                            .actions
                            .push(Action::OpenUrl(portwatch::SITE_URL.to_string()));
                    }
                    if ui
                        .add_enabled(
                            !loading,
                            egui::Button::new(
                                RichText::new(if loading { "Refreshing..." } else { "Refresh" })
                                    .size(11.5)
                                    .color(MUTED),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        state.actions.push(Action::PortwatchRefresh);
                    }
                    if cached_only && state.portwatch.is_some() {
                        ui.label(RichText::new("cached copy").size(11.0).color(MUTED));
                    }
                });
            });
            if let Some(line) = &news_line {
                ui.add_space(2.0);
                ui.label(RichText::new(line).size(12.0).color(MUTED));
            }
            for alert in &alerts {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&alert.text).size(12.0).color(AMBER));
                    if let Some(url) = &alert.url {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Details").size(11.5).color(MUTED))
                                    .frame(false),
                            )
                            .clicked()
                        {
                            state.actions.push(Action::OpenUrl(url.clone()));
                        }
                    }
                });
            }
        });
}

fn draw_tracker(ui: &mut egui::Ui, core: &Core, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [190.0, 26.0],
            TextEdit::singleline(&mut state.tracker_query).hint_text("Search builds"),
        );
        ui.checkbox(
            &mut state.tracker_mine_only,
            RichText::new("In launcher").size(12.5).color(TEXT),
        );
        if ui
            .add_enabled(
                !state.portwatch_loading,
                egui::Button::new(
                    RichText::new(if state.portwatch_loading {
                        "Refreshing..."
                    } else {
                        "Refresh"
                    })
                    .size(12.0)
                    .color(MUTED),
                ),
            )
            .clicked()
        {
            state.actions.push(Action::PortwatchRefresh);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Open tracker").size(11.5).color(MUTED))
                        .frame(false),
                )
                .clicked()
            {
                state
                    .actions
                    .push(Action::OpenUrl(portwatch::SITE_URL.to_string()));
            }
        });
    });

    let Some(snapshot) = state.portwatch.clone() else {
        ui.add_space(6.0);
        if state.portwatch_loading {
            ui.label(
                RichText::new("Loading the PortWatch tracker...")
                    .size(12.0)
                    .color(MUTED),
            );
        } else if let Some(err) = &state.portwatch_error {
            ui.label(
                RichText::new(format!("PortWatch unavailable: {err}"))
                    .size(12.0)
                    .color(AMBER),
            );
        } else {
            ui.label(
                RichText::new("No PortWatch data yet.")
                    .size(12.0)
                    .color(MUTED),
            );
        }
        return;
    };

    let mine: std::collections::BTreeSet<String> = core
        .builds
        .iter()
        .map(|build| model::portwatch_id(build, &core.values(&build.id)))
        .filter(|id| !id.is_empty())
        .collect();

    let query = state.tracker_query.trim().to_lowercase();
    let efforts: Vec<&portwatch::Effort> = snapshot
        .tracker
        .efforts
        .iter()
        .filter(|effort| {
            if state.tracker_mine_only && !mine.contains(effort.id.as_str()) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let haystack = format!(
                "{} {} {} {} {}",
                effort.name,
                effort.id,
                effort.repo.as_deref().unwrap_or(""),
                effort.approach,
                effort.summary
            )
            .to_lowercase();
            query
                .split_whitespace()
                .all(|token| haystack.contains(token))
        })
        .collect();

    ui.add_space(6.0);
    ui.label(
        RichText::new(format!(
            "{} tracked efforts, updated {}",
            efforts.len(),
            portwatch::short_date(&snapshot.tracker.updated)
        ))
        .size(11.5)
        .color(MUTED),
    );
    ui.add_space(8.0);

    if efforts.is_empty() {
        ui.label(
            RichText::new("No efforts match this filter.")
                .size(12.0)
                .color(MUTED),
        );
        return;
    }

    for (index, effort) in efforts.iter().enumerate() {
        let stats = snapshot.build_stats(&effort.id);
        draw_effort_card(
            ui,
            effort,
            index,
            mine.contains(effort.id.as_str()),
            stats,
            &mut state.actions,
        );
        ui.add_space(4.0);
    }
}

fn draw_effort_card(
    ui: &mut egui::Ui,
    effort: &portwatch::Effort,
    rank: usize,
    is_mine: bool,
    stats: Option<&portwatch::BuildStats>,
    actions: &mut Vec<Action>,
) {
    let repo_url = effort.repo_url();
    egui::Frame::new()
        .fill(if is_mine { RAISED } else { SURFACE })
        .stroke(Stroke::new(
            1.0_f32,
            if is_mine { ACCENT } else { HAIRLINE },
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:02}", rank + 1))
                        .size(14.0)
                        .color(if is_mine { ACCENT } else { MUTED }),
                );
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&effort.name).size(14.0).color(TEXT));
                        if is_mine {
                            ui.label(RichText::new("In launcher").size(10.5).color(ACCENT));
                        }
                        if !effort.tier.is_empty() {
                            ui.label(RichText::new(&effort.tier).size(10.5).color(MUTED));
                        }
                        if let Some(stats) = stats {
                            if !stats.status.is_empty() {
                                let color = match stats.status.as_str() {
                                    "testing" => ACCENT,
                                    "retired" => MUTED,
                                    _ => AMBER,
                                };
                                ui.label(RichText::new(&stats.status).size(10.5).color(color));
                            }
                        }
                    });
                    let mut meta = effort.repo.clone().unwrap_or_default();
                    if !effort.approach.is_empty() {
                        if !meta.is_empty() {
                            meta.push_str(" · ");
                        }
                        meta.push_str(&effort.approach);
                    }
                    if !effort.gpu.is_empty() {
                        if !meta.is_empty() {
                            meta.push_str(" · ");
                        }
                        meta.push_str(&effort.gpu.join("/"));
                    }
                    if !meta.is_empty() {
                        ui.label(RichText::new(meta).size(11.0).color(MUTED));
                    }
                    ui.horizontal(|ui| {
                        progress_bar(ui, effort_milestone(&effort.gta), ACCENT);
                        let mut numbers = String::new();
                        if effort.gta.fps > 0.0 {
                            numbers.push_str(&format!("~{:.0} fps", effort.gta.fps));
                        }
                        if let Some(stats) = stats {
                            if let Some(range) = &stats.fps_range {
                                if range.len() == 2 {
                                    if !numbers.is_empty() {
                                        numbers.push_str(" · ");
                                    }
                                    numbers
                                        .push_str(&format!("{:.0}-{:.0} fps", range[0], range[1]));
                                }
                            }
                            if stats.testers > 0 {
                                if !numbers.is_empty() {
                                    numbers.push_str(" · ");
                                }
                                numbers.push_str(&format!("{} testers", stats.testers));
                            }
                        }
                        if !numbers.is_empty() {
                            ui.label(RichText::new(numbers).size(11.0).color(MUTED));
                        }
                    });
                    if !effort.summary.is_empty() {
                        ui.label(
                            RichText::new(truncate(&effort.summary, 160))
                                .size(11.5)
                                .color(MUTED),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(url) = &repo_url {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Repo").size(11.5).color(MUTED))
                                    .frame(false),
                            )
                            .clicked()
                        {
                            actions.push(Action::OpenUrl(url.clone()));
                        }
                    }
                });
            });
        });
}

fn effort_milestone(g: &portwatch::GtaProgress) -> f32 {
    let stages = [g.loads, g.boots, g.menu, g.world];
    let reached: f64 = stages.iter().map(|v| v.clamp(0.0, 1.0)).sum();
    (reached / stages.len() as f64) as f32
}

fn progress_bar(ui: &mut egui::Ui, fraction: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(120.0, 6.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(3), RAISED);
    let fill = rect.shrink2(egui::vec2(1.0, 1.0));
    let width = (fill.width() * fraction.clamp(0.0, 1.0)).max(0.0);
    if width > 0.0 {
        let fill_rect = egui::Rect::from_min_size(fill.min, egui::vec2(width, fill.height()));
        painter.rect_filled(fill_rect, CornerRadius::same(2), color);
    }
}

fn draw_mods(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let values = core.values(&build.id);
    let pw_id = model::portwatch_id(build, &values);
    let build_id = build.id.clone();

    ui.horizontal(|ui| {
        ui.add_sized(
            [200.0, 26.0],
            TextEdit::singleline(&mut state.mods_query).hint_text("Search mods"),
        );
        let scope_label = if state.mods_all_builds {
            "All builds"
        } else {
            build.name.as_str()
        };
        egui::ComboBox::from_id_salt("mods-scope")
            .width(120.0)
            .selected_text(scope_label)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut state.mods_all_builds, false, "This build");
                ui.selectable_value(&mut state.mods_all_builds, true, "All builds");
            });
        egui::ComboBox::from_id_salt("mods-sort")
            .width(110.0)
            .selected_text(state.mods_sort.label())
            .show_ui(ui, |ui| {
                for sort in [
                    ModSort::Trending,
                    ModSort::Stars,
                    ModSort::Recent,
                    ModSort::Name,
                ] {
                    ui.selectable_value(&mut state.mods_sort, sort, sort.label());
                }
            });
        if ui
            .add_enabled(
                !state.portwatch_loading,
                egui::Button::new(
                    RichText::new(if state.portwatch_loading {
                        "Refreshing..."
                    } else {
                        "Refresh"
                    })
                    .size(12.0)
                    .color(MUTED),
                ),
            )
            .clicked()
        {
            state.actions.push(Action::PortwatchRefresh);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Open mods page").size(11.5).color(MUTED))
                        .frame(false),
                )
                .clicked()
            {
                state
                    .actions
                    .push(Action::OpenUrl(portwatch::MODS_URL.to_string()));
            }
        });
    });

    if !state.mods_all_builds && pw_id.is_empty() {
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "No PortWatch build id is set for {}. Set one under Options or switch to All builds.",
                build.name
            ))
            .size(12.0)
            .color(AMBER),
        );
    }

    let mut pending: Vec<Action> = Vec::new();

    match state.portwatch.as_ref() {
        Some(snapshot) => {
            let updated = portwatch::short_date(&snapshot.mods.updated);
            let total = snapshot.mods.mods.len();
            let mut line = format!("{total} mods, updated {updated}");
            if let Some(err) = &state.portwatch_error {
                line.push_str(&format!(" (cached: {})", truncate(err, 60)));
            }
            ui.add_space(4.0);
            ui.label(RichText::new(line).size(11.5).color(MUTED));
        }
        None => {
            ui.add_space(4.0);
            if state.portwatch_loading {
                ui.label(
                    RichText::new("Loading mods from portwatch-vi.xyz...")
                        .size(12.0)
                        .color(MUTED),
                );
            } else if let Some(err) = &state.portwatch_error {
                ui.label(
                    RichText::new(format!("PortWatch unavailable: {err}"))
                        .size(12.0)
                        .color(AMBER),
                );
            } else {
                ui.label(
                    RichText::new("No PortWatch data yet.")
                        .size(12.0)
                        .color(MUTED),
                );
            }
        }
    }

    let installed_here: Vec<portwatch::InstalledMod> = state
        .installed
        .for_build(&build_id)
        .into_iter()
        .cloned()
        .collect();
    if !installed_here.is_empty() {
        ui.add_space(10.0);
        hairline(ui);
        ui.add_space(10.0);
        group_title(ui, "Installed in this build");
        for entry in &installed_here {
            egui::Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&entry.name).size(13.0).color(TEXT));
                        ui.label(RichText::new(&entry.tag).size(11.5).color(MUTED));
                        ui.label(
                            RichText::new(format!("{} files", entry.files.len()))
                                .size(11.0)
                                .color(MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Uninstall").size(11.5).color(MUTED),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                pending.push(Action::UninstallMod {
                                    mod_id: entry.mod_id.clone(),
                                    build_id: build_id.clone(),
                                });
                            }
                        });
                    });
                    ui.label(
                        RichText::new(truncate(&entry.target, 90))
                            .size(11.0)
                            .color(MUTED),
                    );
                });
            ui.add_space(4.0);
        }
    }

    if state.portwatch.is_none() {
        state.actions.extend(pending);
        return;
    }

    ui.add_space(10.0);
    hairline(ui);
    ui.add_space(10.0);

    let query = state.mods_query.clone();
    let all_builds = state.mods_all_builds;
    let sort = state.mods_sort;
    let installing = state.installing_mod.clone();

    let Some(snapshot) = state.portwatch.as_ref() else {
        state.actions.extend(pending);
        return;
    };
    let mut matching: Vec<&portwatch::ModEntry> = snapshot
        .mods
        .mods
        .iter()
        .filter(|entry| {
            if !all_builds && !pw_id.is_empty() && entry.works_on(&pw_id).is_none() {
                return false;
            }
            entry.matches(&query)
        })
        .collect();
    match sort {
        ModSort::Trending => matching.sort_by(|a, b| {
            b.trending
                .cmp(&a.trending)
                .then(b.stars().cmp(&a.stars()))
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        ModSort::Stars => matching.sort_by(|a, b| {
            b.stars()
                .cmp(&a.stars())
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        ModSort::Recent => matching.sort_by(|a, b| {
            b.gh.pushed_at
                .as_deref()
                .unwrap_or("")
                .cmp(a.gh.pushed_at.as_deref().unwrap_or(""))
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        ModSort::Name => matching.sort_by_key(|a| a.name.to_lowercase()),
    }
    let total_matching = matching.len();
    let shown = matching.len().min(80);
    let busy = installing.is_some() || state.install_plan.is_some();
    for entry in matching.iter().take(shown) {
        draw_mod_card(
            ui,
            entry,
            &pw_id,
            all_builds,
            state.installed.has(&entry.id, &build_id),
            installing.as_deref() == Some(entry.id.as_str()),
            busy,
            &mut pending,
        );
    }
    if total_matching > shown {
        ui.label(
            RichText::new(format!(
                "Showing {shown} of {total_matching} matching mods. Refine the search to see more."
            ))
            .size(11.5)
            .color(MUTED),
        );
    } else if total_matching == 0 {
        ui.label(
            RichText::new("No mods match this filter.")
                .size(12.0)
                .color(MUTED),
        );
    }
    state.actions.extend(pending);
}

#[allow(clippy::too_many_arguments)]
fn draw_mod_card(
    ui: &mut egui::Ui,
    entry: &portwatch::ModEntry,
    pw_id: &str,
    all_builds: bool,
    installed: bool,
    installing: bool,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&entry.name).size(13.5).color(TEXT));
                ui.label(RichText::new(&entry.category).size(11.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if installed {
                        ui.label(RichText::new("Installed").size(11.5).color(ACCENT));
                    } else if installing {
                        ui.label(RichText::new("Downloading...").size(11.5).color(AMBER));
                    } else if ui
                        .add_enabled(
                            !busy && !entry.repo.trim().is_empty(),
                            egui::Button::new(RichText::new("Install").size(12.0).color(TEXT))
                                .fill(RAISED)
                                .corner_radius(CornerRadius::same(6)),
                        )
                        .clicked()
                    {
                        actions.push(Action::InstallMod {
                            mod_id: entry.id.clone(),
                            name: entry.name.clone(),
                            repo: entry.repo.clone(),
                        });
                    }
                    if !entry.repo.trim().is_empty()
                        && ui
                            .add(
                                egui::Button::new(RichText::new("Repo").size(11.5).color(MUTED))
                                    .frame(false),
                            )
                            .clicked()
                    {
                        actions.push(Action::OpenUrl(portwatch::repo_url(&entry.repo)));
                    }
                    if entry.release_tag().is_some()
                        && ui
                            .add(
                                egui::Button::new(
                                    RichText::new(entry.release_tag().unwrap_or(""))
                                        .size(11.5)
                                        .color(MUTED),
                                )
                                .frame(false),
                            )
                            .clicked()
                    {
                        actions.push(Action::OpenUrl(portwatch::release_page_url(&entry.repo)));
                    }
                });
            });
            let description = entry.description();
            if !description.trim().is_empty() {
                ui.label(
                    RichText::new(truncate(description, 190))
                        .size(12.0)
                        .color(MUTED),
                );
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let works_text = if all_builds || pw_id.is_empty() {
                    if entry.works.is_empty() {
                        "no tested builds".to_string()
                    } else {
                        format!(
                            "works: {}",
                            entry
                                .works
                                .iter()
                                .take(4)
                                .map(|works| format!("{} {}/{}", works.name, works.yes, works.n))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    }
                } else {
                    match entry.works_on(pw_id) {
                        Some(works) => format!("works on {pw_id} {}/{}", works.yes, works.n),
                        None => "not tested on this build".to_string(),
                    }
                };
                let works_color =
                    if !all_builds && !pw_id.is_empty() && entry.works_on(pw_id).is_none() {
                        AMBER
                    } else {
                        MUTED
                    };
                ui.label(RichText::new(works_text).size(11.0).color(works_color));
                ui.label(
                    RichText::new(format!("{} stars", entry.stars()))
                        .size(11.0)
                        .color(MUTED),
                );
                if let Some(licence) = entry.gh.licence.as_deref() {
                    ui.label(RichText::new(licence).size(11.0).color(MUTED));
                }
                if let Some(pushed) = entry.gh.pushed_at.as_deref() {
                    let pushed = portwatch::short_date(pushed);
                    if !pushed.is_empty() {
                        ui.label(
                            RichText::new(format!("active {pushed}"))
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                }
            });
        });
    ui.add_space(6.0);
}

fn draw_overview(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let build_id = build.id.clone();
    let protons = state.protons.clone();
    let meta = state.meta.clone();
    let vals: &mut BuildValues = core.settings.builds.entry(build_id.clone()).or_default();

    if !build.is_native() {
        group_title(ui, "Runner");
        if let Some(runner_env) = build.runner_env.as_deref() {
            if !runner_env.trim().is_empty() && !build.runners.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Runner").size(12.0).color(MUTED));
                    let mut runner = if vals.runner.trim().is_empty() {
                        build.runners[0].clone()
                    } else {
                        vals.runner.clone()
                    };
                    egui::ComboBox::from_id_salt("runner-select")
                        .width(140.0)
                        .selected_text(runner.clone())
                        .show_ui(ui, |ui| {
                            for c in &build.runners {
                                ui.selectable_value(&mut runner, c.clone(), c);
                            }
                        });
                    if runner != vals.runner {
                        vals.runner = runner;
                    }
                    ui.label(
                        RichText::new(format!("via {runner_env}"))
                            .size(11.0)
                            .color(MUTED),
                    );
                });
                ui.add_space(6.0);
            }
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Proton").size(12.0).color(MUTED));
            let current_proton = if vals.proton.trim().is_empty() {
                "(auto-detect)".to_string()
            } else {
                vals.proton.clone()
            };
            let mut selected = current_proton.clone();
            egui::ComboBox::from_id_salt("proton-select")
                .width(430.0)
                .selected_text(selected.clone())
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected, String::new(), "(auto-detect)");
                    for p in &protons {
                        ui.selectable_value(&mut selected, p.clone(), p);
                    }
                    if !vals.proton.trim().is_empty() && !protons.iter().any(|p| p == &vals.proton)
                    {
                        let shown = vals.proton.clone();
                        ui.selectable_value(&mut selected, vals.proton.clone(), shown);
                    }
                });
            if selected != current_proton {
                vals.proton = selected;
            }
            if ui.button("Browse...").clicked() {
                state.actions.push(Action::BrowseProton);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Prefix").size(12.0).color(MUTED));
            let width = (ui.available_width() - 70.0).max(120.0);
            ui.add_sized(
                [width, 26.0],
                TextEdit::singleline(&mut vals.prefix).hint_text(&build.prefix_default),
            );
            if ui.button("Folder...").clicked() {
                state.actions.push(Action::BrowsePrefix);
            }
        });
        ui.add_space(12.0);
        hairline(ui);
        ui.add_space(12.0);
    }

    group_title(ui, "Maintenance");
    ui.horizontal(|ui| {
        let native = build.is_native();
        if !native
            && ui
                .add_enabled(!state.running, egui::Button::new("Check setup"))
                .clicked()
        {
            state.actions.push(Action::CheckSetup);
        }
        let supports_install = meta.as_ref().map(|m| m.supports_install).unwrap_or(false);
        if !native
            && supports_install
            && ui
                .add_enabled(!state.running, egui::Button::new("Install shader compiler"))
                .clicked()
        {
            state.actions.push(Action::InstallCompiler);
        }
        let has_update = meta.as_ref().map(|m| m.has_update).unwrap_or(false);
        if ui
            .add_enabled(
                !state.running && has_update,
                egui::Button::new("Update build"),
            )
            .clicked()
        {
            state.actions.push(Action::Update);
        }
        if ui.button("Save settings").clicked() {
            state.actions.push(Action::Save);
        }
    });
}

fn draw_options(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let build_id = build.id.clone();
    let vals: &mut BuildValues = core.settings.builds.entry(build_id.clone()).or_default();

    if !build.options.is_empty() {
        group_title(ui, "Graphics and layer");
        egui::Grid::new("build-options")
            .num_columns(2)
            .spacing([20.0, 10.0])
            .show(ui, |ui| {
                for option in &build.options {
                    draw_option(ui, build, vals, option, state);
                }
            });
        ui.add_space(12.0);
        hairline(ui);
        ui.add_space(12.0);
    }

    group_title(ui, "Overrides");
    egui::Grid::new("advanced-grid")
        .num_columns(2)
        .spacing([20.0, 10.0])
        .show(ui, |ui| {
            ui.label(RichText::new("Extra args").size(12.0).color(MUTED));
            let width = (ui.available_width() - 10.0).max(160.0);
            ui.add_sized(
                [width, 26.0],
                TextEdit::singleline(&mut vals.extra_args).hint_text("e.g. --stream-budget 8000"),
            );
            ui.end_row();
            ui.label(RichText::new("Extra env").size(12.0).color(MUTED));
            ui.add_sized(
                [width, 26.0],
                TextEdit::singleline(&mut vals.extra_env).hint_text("One KEY=value per line"),
            );
            ui.end_row();
            ui.label(RichText::new("PortWatch id").size(12.0).color(MUTED));
            ui.add_sized(
                [width, 26.0],
                TextEdit::singleline(&mut vals.portwatch_id).hint_text(
                    if build.portwatch.trim().is_empty() {
                        "e.g. vodka, cnf, larp-amd"
                    } else {
                        "Override the registry PortWatch build id"
                    },
                ),
            );
            ui.end_row();
        });
    ui.add_space(12.0);
    if ui.button("Save settings").clicked() {
        state.actions.push(Action::Save);
    }
}

fn draw_saves(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    group_title(ui, "Shared save folder");
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(&core.settings.saves_dir)
                .size(12.0)
                .color(MUTED),
        );
        if ui.button("Open").clicked() {
            state.actions.push(Action::OpenSaves);
        }
    });
    ui.add_space(8.0);
    ui.label(
        RichText::new(
            state
                .saves_info
                .as_deref()
                .unwrap_or("Reading save folder..."),
        )
        .size(12.0)
        .color(MUTED),
    );
    ui.add_space(12.0);
    hairline(ui);
    ui.add_space(12.0);
    group_title(ui, "Backups");
    ui.horizontal(|ui| {
        if ui.button("Backup now").clicked() {
            state.actions.push(Action::BackupNow);
        }
        if ui.button("Restore...").clicked() {
            state.actions.push(Action::RestorePrompt);
        }
    });
}

fn draw_settings(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Settings").size(22.0).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(egui::Button::new(RichText::new("Back").size(12.0).color(MUTED)).frame(false))
                .clicked()
            {
                state.show_settings = false;
            }
        });
    });
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    let mut game_path = core.settings.game_path.clone();
    group_title(ui, "Game");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 170.0).max(120.0);
        ui.add_sized(
            [width, 26.0],
            TextEdit::singleline(&mut game_path)
                .hint_text("game_scarlett_master.exe or its folder"),
        );
        if ui.button("Exe...").clicked() {
            state.actions.push(Action::BrowseGameExe);
        }
        if ui.button("Folder...").clicked() {
            state.actions.push(Action::BrowseGameDir);
        }
    });
    ui.label(
        RichText::new("Shared by every build. Pick the game once here.")
            .size(11.5)
            .color(MUTED),
    );
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    let mut mangohud = core.settings.mangohud;
    let mut mangohud_config = core.settings.mangohud_config.clone();
    let mut drpc = core.settings.drpc;
    let mut backup_keep = core.settings.backup_keep;
    let mut backup_before = core.settings.backup_before_launch;
    let mut saves_dir = core.settings.saves_dir.clone();
    let mut auto_launch = core.settings.auto_launch;
    let mut default_build = core.settings.current_build.clone();
    let mut hidden = core.settings.hide_legacy_builds.clone();

    group_title(ui, "Overlay");
    ui.checkbox(
        &mut mangohud,
        RichText::new("MangoHud").size(13.0).color(TEXT),
    );
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Config").size(12.0).color(MUTED));
        let width = (ui.available_width() - 10.0).max(200.0);
        ui.add_sized(
            [width, 26.0],
            TextEdit::singleline(&mut mangohud_config).hint_text("fps,frametime"),
        );
    });
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    group_title(ui, "Saves");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 80.0).max(160.0);
        ui.add_sized(
            [width, 26.0],
            TextEdit::singleline(&mut saves_dir).hint_text("Shared data folder"),
        );
        if ui.button("Folder...").clicked() {
            state.actions.push(Action::BrowseSaves);
        }
    });
    ui.label(
        RichText::new("One save folder shared by every build.")
            .size(11.5)
            .color(MUTED),
    );
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Keep backups").size(12.0).color(MUTED));
        ui.add(egui::DragValue::new(&mut backup_keep).range(1..=200));
    });
    ui.add_space(6.0);
    ui.checkbox(
        &mut backup_before,
        RichText::new("Backup before launch").size(13.0).color(TEXT),
    );
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    group_title(ui, "Startup");
    ui.horizontal(|ui| {
        ui.label(RichText::new("Default build").size(12.0).color(MUTED));
        let current_name = core
            .builds
            .iter()
            .find(|build| build.id == default_build)
            .map(|build| build.name.clone())
            .unwrap_or_else(|| "Select a build".to_string());
        egui::ComboBox::from_id_salt("default-build")
            .width(180.0)
            .selected_text(current_name)
            .show_ui(ui, |ui| {
                for build in &core.builds {
                    ui.selectable_value(&mut default_build, build.id.clone(), &build.name);
                }
            });
    });
    ui.add_space(6.0);
    ui.checkbox(
        &mut auto_launch,
        RichText::new("Launch the default build on open")
            .size(13.0)
            .color(TEXT),
    );
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    group_title(ui, "Builds");
    for build in &core.builds {
        let mut visible = !hidden.iter().any(|id| id == &build.id);
        if ui
            .checkbox(
                &mut visible,
                RichText::new(&build.name).size(13.0).color(TEXT),
            )
            .changed()
        {
            if visible {
                hidden.retain(|id| id != &build.id);
            } else if !hidden.iter().any(|id| id == &build.id) {
                hidden.push(build.id.clone());
            }
        }
    }
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    group_title(ui, "Integration");
    if ui
        .checkbox(
            &mut drpc,
            RichText::new("Discord Rich Presence")
                .size(13.0)
                .color(TEXT),
        )
        .changed()
    {
        state.actions.push(Action::DrpcToggled(drpc));
    }
    ui.add_space(14.0);
    hairline(ui);
    ui.add_space(14.0);

    group_title(ui, "Lucid");
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Version {}", crate::updater::self_version()))
                .size(12.0)
                .color(MUTED),
        );
        if ui
            .add_enabled(
                !state.self_updating,
                egui::Button::new(if state.self_updating {
                    "Updating..."
                } else {
                    "Check for updates"
                }),
            )
            .clicked()
        {
            state.actions.push(Action::CheckSelfUpdate);
        }
    });
    ui.label(
        RichText::new(
            "Lucid checks Cryptorial0/Lucid for a newer release on startup and asks before replacing itself.",
        )
        .size(11.5)
        .color(MUTED),
    );
    ui.add_space(16.0);
    if ui.button("Save settings").clicked() {
        state.actions.push(Action::Save);
    }

    core.settings.mangohud = mangohud;
    core.settings.mangohud_config = mangohud_config;
    core.settings.backup_keep = backup_keep;
    core.settings.backup_before_launch = backup_before;
    core.settings.drpc = drpc;
    core.settings.game_path = game_path;
    core.settings.saves_dir = saves_dir;
    core.settings.auto_launch = auto_launch;
    if default_build != core.settings.current_build {
        state.actions.push(Action::SwitchBuild(default_build));
    }
    core.settings.hide_legacy_builds = hidden;
}

fn draw_option(
    ui: &mut egui::Ui,
    build: &Build,
    vals: &mut BuildValues,
    option: &BuildOption,
    state: &mut UiState,
) {
    let label = if option.label.trim().is_empty() {
        option.key.clone()
    } else {
        option.label.clone()
    };
    let current = model::option_value(build, vals, option);
    match option.kind.as_str() {
        "env-check" | "arg-flag" | "cli-check" => {
            let mut checked = model::value_as_bool(&current);
            if ui
                .checkbox(&mut checked, RichText::new(label).size(13.0).color(TEXT))
                .changed()
            {
                vals.options
                    .insert(option.key.clone(), Value::Bool(checked));
            }
            ui.end_row();
        }
        "env-dir" => {
            ui.label(RichText::new(label).size(12.0).color(MUTED));
            ui.horizontal(|ui| {
                let mut text = model::value_as_string(&current);
                let width = (ui.available_width() - 80.0).max(80.0);
                if ui
                    .add_sized([width, 26.0], TextEdit::singleline(&mut text))
                    .changed()
                {
                    vals.options
                        .insert(option.key.clone(), Value::String(text.clone()));
                }
                if ui.button("Folder...").clicked() {
                    state.actions.push(Action::BrowseOption(option.key.clone()));
                }
            });
            ui.end_row();
        }
        "env-text" => {
            ui.label(RichText::new(label).size(12.0).color(MUTED));
            let mut text = model::value_as_string(&current);
            let width = (ui.available_width() - 10.0).max(160.0);
            if ui
                .add_sized([width, 26.0], TextEdit::singleline(&mut text))
                .changed()
            {
                vals.options
                    .insert(option.key.clone(), Value::String(text.clone()));
            }
            ui.end_row();
        }
        _ => {
            ui.label(RichText::new(label).size(12.0).color(MUTED));
            let mut text = model::value_as_string(&current);
            let display = if text.trim().is_empty() {
                "default".to_string()
            } else {
                model::option_choice_label(option, &text)
            };
            egui::ComboBox::from_id_salt(format!("option-{}", option.key))
                .width(220.0)
                .selected_text(display)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut text, String::new(), "default");
                    for value in &option.values {
                        if !value.is_empty() {
                            let shown = model::option_choice_label(option, value);
                            ui.selectable_value(&mut text, value.clone(), shown);
                        }
                    }
                    if !text.trim().is_empty() && !option.values.iter().any(|v| v == &text) {
                        let shown = text.clone();
                        ui.selectable_value(&mut text, shown.clone(), shown);
                    }
                });
            if model::value_as_string(&current) != text {
                vals.options.insert(option.key.clone(), Value::String(text));
            }
            ui.end_row();
        }
    }
}

fn draw_output(ui: &mut egui::Ui, state: &mut UiState, open_t: f32) {
    ui.horizontal(|ui| {
        let label = if state.log_open {
            "Hide output"
        } else {
            "Show output"
        };
        if ui
            .add(egui::Button::new(RichText::new(label).size(12.0).color(MUTED)).frame(false))
            .clicked()
        {
            state.log_open = !state.log_open;
        }
        if state.log_open
            && ui
                .add(egui::Button::new(RichText::new("Clear").size(12.0).color(MUTED)).frame(false))
                .clicked()
        {
            state.log.clear();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(&state.status).size(12.0).color(MUTED));
        });
    });
    if open_t <= 0.001 {
        return;
    }
    let t = open_t.clamp(0.0, 1.0);
    ui.add_space(6.0 * t);
    ui.scope(|ui| {
        ui.multiply_opacity(t);
        let inner_height = (180.0 * t).max(1.0);
        egui::Frame::new()
            .fill(Color32::from_rgb(16, 15, 18))
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_height(inner_height);
                egui::ScrollArea::vertical()
                    .id_salt("log-scroll")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .max_height(inner_height)
                    .show(ui, |ui| {
                        if state.log.is_empty() {
                            ui.weak("(no output yet)");
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&state.log)
                                        .monospace()
                                        .size(11.5)
                                        .color(Color32::from_rgb(210, 208, 214)),
                                )
                                .selectable(true),
                            );
                        }
                    });
            });
    });
}

fn draw_splash(ui: &mut egui::Ui, state: &mut UiState) {
    let rect = ui.max_rect();
    let elapsed = state
        .splash_started
        .map(|started| started.elapsed().as_secs_f32())
        .unwrap_or(1.0);
    let fade = (elapsed / 0.45).clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - fade).powi(3);
    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, (ease * 255.0).round() as u8);
    let mut image_bottom = rect.center().y;
    if let Some(texture) = &state.splash_tex {
        let size = texture.size_vec2();
        if size.x > 0.0 && size.y > 0.0 {
            let scale = ((rect.width() * 0.72) / size.x)
                .min((rect.height() * 0.70) / size.y)
                .min(1.0)
                * (0.94 + 0.06 * ease);
            let draw_size = size * scale;
            let image_rect =
                egui::Rect::from_center_size(rect.center() - egui::vec2(0.0, 12.0), draw_size);
            ui.painter().image(
                texture.id(),
                image_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                tint,
            );
            image_bottom = image_rect.max.y;
        }
    }
    ui.painter().text(
        egui::pos2(rect.center().x, image_bottom + 12.0),
        Align2::CENTER_TOP,
        "Launching... (click to dismiss)",
        FontId::proportional(13.0),
        with_alpha(MUTED, ease),
    );
    let response = ui.interact(rect, egui::Id::new("vi-splash"), egui::Sense::click());
    if response.clicked() {
        state.splash = false;
        state.splash_started = None;
    }
    if state
        .splash_started
        .map(|s| s.elapsed() > Duration::from_secs(30 * 60))
        .unwrap_or(false)
    {
        state.splash = false;
        state.splash_started = None;
    }
    if fade < 1.0 {
        ui.ctx().request_repaint();
    } else {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
}

fn draw_alert(ctx: &egui::Context, state: &mut UiState) {
    let Some(alert) = state.alert.clone() else {
        return;
    };
    egui::Window::new(alert.title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.label(alert.text);
            ui.add_space(6.0);
            if ui.button("OK").clicked() {
                state.alert = None;
            }
        });
}

fn draw_update(ctx: &egui::Context, state: &mut UiState) {
    let Some(info) = state.pending_update.clone() else {
        return;
    };
    let mut install = false;
    let mut later = false;
    egui::Window::new("Update available")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.label(format!("{}: {}", info.build_name, info.tag));
            ui.label(format!(
                "Asset: {} ({})",
                info.asset_name,
                util::human_size(info.asset_size)
            ));
            ui.label(format!(
                "Installed: {}",
                if info.installed.trim().is_empty() {
                    "unknown"
                } else {
                    &info.installed
                }
            ));
            ui.add_space(4.0);
            ui.label("Files listed under preserve in the registry are kept.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Install update").clicked() {
                    install = true;
                }
                if ui.button("Later").clicked() {
                    later = true;
                }
            });
        });
    if install {
        state.pending_update = None;
        state.actions.push(Action::ApplyUpdate(info));
    } else if later {
        state.pending_update = None;
        state.status = "Update cancelled".to_string();
    }
}

fn draw_self_update(ctx: &egui::Context, state: &mut UiState) {
    let Some(info) = state.pending_self_update.clone() else {
        return;
    };
    let mut install = false;
    let mut later = false;
    egui::Window::new("Lucid update available")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(380.0);
            ui.label(format!(
                "Lucid {} is available (installed {}).",
                info.tag, info.installed
            ));
            ui.add_space(4.0);
            ui.label(format!(
                "Release asset: {} ({})",
                info.asset_name,
                util::human_size(info.asset_size)
            ));
            ui.label("Lucid replaces its own binary atomically. Restart to use the new version.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!state.self_updating, egui::Button::new("Install update"))
                    .clicked()
                {
                    install = true;
                }
                if ui.button("Later").clicked() {
                    later = true;
                }
            });
        });
    if install {
        state.pending_self_update = None;
        state.actions.push(Action::ApplySelfUpdate(info));
    } else if later {
        state.pending_self_update = None;
        state.status = format!("Lucid {} postponed", info.tag);
    }
}

fn draw_download_prompt(ctx: &egui::Context, core: &Core, state: &mut UiState) {
    let Some(build_id) = state.download_prompt.clone() else {
        return;
    };
    if state.downloading_build.as_deref() == Some(build_id.as_str()) {
        state.download_prompt = None;
        return;
    }
    let Some(build) = core.builds.iter().find(|build| build.id == build_id) else {
        state.download_prompt = None;
        return;
    };
    if !build.download_available() {
        state.download_prompt = None;
        return;
    }
    let values = core.values(&build.id);
    if !model::build_missing(build, &values) {
        state.download_prompt = None;
        return;
    }
    let target = model::build_path(build, &values);
    let repo = build.download.repo.clone();
    let asset_glob = build.download.asset_glob.clone();
    let name = build.name.clone();
    let mut download = false;
    let mut cancel = false;
    egui::Window::new("Download build")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(420.0);
            ui.label(format!("{name} is not installed."));
            ui.add_space(4.0);
            ui.label(format!(
                "Download the newest release matching {asset_glob} from {repo} into:"
            ));
            ui.monospace(target.display().to_string());
            ui.add_space(4.0);
            ui.label("Existing non-empty folders are left untouched.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Download").clicked() {
                    download = true;
                }
                if ui.button("Not now").clicked() {
                    cancel = true;
                }
            });
        });
    if download {
        state.download_prompt = None;
        state.log_open = true;
        state.actions.push(Action::DownloadBuild {
            build_id: build.id.clone(),
        });
    } else if cancel {
        state.download_prompt = None;
    }
}

fn draw_install_prompt(ctx: &egui::Context, core: &Core, state: &mut UiState) {
    let Some(build_id) = state.install_prompt.clone() else {
        return;
    };
    let Some(build) = core.builds.iter().find(|build| build.id == build_id) else {
        state.install_prompt = None;
        return;
    };
    if !build.install_available() {
        state.install_prompt = None;
        return;
    }
    let name = build.name.clone();
    let hint = build.install_hint.clone();
    let url = build.install_url.clone();
    let mut open = false;
    let mut close = false;
    egui::Window::new("Install runtime")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(440.0);
            ui.label(format!("{name} is not installed."));
            ui.add_space(4.0);
            ui.label(hint);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Open project page").clicked() {
                    open = true;
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
    if open {
        state.install_prompt = None;
        state.actions.push(Action::OpenUrl(url));
    } else if close {
        state.install_prompt = None;
    }
}

fn draw_restore(ctx: &egui::Context, core: &mut Core, state: &mut UiState) {
    if let Some(path) = state.restore_confirm.clone() {
        let mut yes = false;
        let mut no = false;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        egui::Window::new("Restore saves")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!(
                    "Restore {name} over {}?",
                    core.saves_dir().display()
                ));
                ui.label("A pre-restore backup is taken first.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Restore").clicked() {
                        yes = true;
                    }
                    if ui.button("Cancel").clicked() {
                        no = true;
                    }
                });
            });
        if yes {
            state.restore_confirm = None;
            state.actions.push(Action::Restore(path));
        } else if no {
            state.restore_confirm = None;
        }
        return;
    }
    if !state.restore_open {
        return;
    }
    let entries = state.restore_entries.clone();
    let mut open = true;
    let mut chosen: Option<PathBuf> = None;
    egui::Window::new("Restore saves")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(680.0)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            if entries.is_empty() {
                ui.label("No backups yet.");
                return;
            }
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .show(ui, |ui| {
                    egui::Grid::new("restore-grid")
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            for entry in &entries {
                                let name = entry
                                    .path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                ui.monospace(name);
                                ui.label(util::human_size(entry.size));
                                ui.label(util::format_epoch(
                                    util::epoch_of(entry.mtime),
                                    "%Y-%m-%d %H:%M",
                                ));
                                if ui.button("Restore").clicked() {
                                    chosen = Some(entry.path.clone());
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    if let Some(path) = chosen {
        state.restore_open = false;
        state.restore_confirm = Some(path);
    }
    if !open {
        state.restore_open = false;
    }
}

fn draw_add_build(ctx: &egui::Context, state: &mut UiState) {
    let Some(draft) = state.add_build.as_mut() else {
        return;
    };
    let mut confirm = false;
    let mut cancel = false;
    let mut pick_folder = false;
    let mut fetch_github: Option<String> = None;
    let has_path = !draft.path.as_os_str().is_empty();
    egui::Window::new("Add build")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.label("Add a launcher from a GitHub release or a local folder.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("GitHub:");
                ui.add_sized(
                    [280.0, 24.0],
                    TextEdit::singleline(&mut draft.github_url)
                        .hint_text("https://github.com/owner/repo"),
                );
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !draft.github_url.trim().is_empty(),
                        egui::Button::new("Fetch from GitHub"),
                    )
                    .clicked()
                {
                    fetch_github = Some(draft.github_url.trim().to_string());
                }
                if ui.button("Choose folder...").clicked() {
                    pick_folder = true;
                }
            });
            if has_path {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.label(format!("Folder: {}", draft.path.display()));
                ui.label(format!(
                    "Template: {}",
                    if draft.template.is_empty() {
                        "generic"
                    } else {
                        &draft.template
                    }
                ));
                ui.horizontal(|ui| {
                    ui.label("Display name:");
                    ui.text_edit_singleline(&mut draft.name);
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if has_path
                    && ui
                        .add_enabled(!draft.name.trim().is_empty(), egui::Button::new("Add"))
                        .clicked()
                {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if let Some(url) = fetch_github {
        state.actions.push(Action::AddFromGithub(url));
    }
    if pick_folder {
        state.actions.push(Action::AddBuildPickFolder);
    }
    if confirm {
        let draft = state.add_build.take().unwrap();
        state.actions.push(Action::AddBuildConfirm {
            path: draft.path,
            name: draft.name,
            template: draft.template,
        });
    } else if cancel {
        state.add_build = None;
    }
}

fn draw_install(ctx: &egui::Context, state: &mut UiState) {
    let Some(plan) = state.install_plan.clone() else {
        return;
    };
    let mut confirm = false;
    let mut cancel = false;
    let mut browse = false;
    let target_path = if state.install_target.trim().is_empty() {
        PathBuf::new()
    } else {
        model::expand(&state.install_target)
    };
    let existing = if target_path.as_os_str().is_empty() {
        Vec::new()
    } else {
        portwatch::conflicts(&plan, &target_path)
    };
    egui::Window::new("Install mod")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(520.0);
            ui.label(RichText::new(&plan.name).size(15.0).color(TEXT));
            ui.label(
                RichText::new(format!(
                    "{}  {}  {} files  {}",
                    plan.repo,
                    plan.tag,
                    plan.files.len(),
                    util::human_size(plan.asset_size)
                ))
                .size(11.5)
                .color(MUTED),
            );
            ui.add_space(8.0);
            ui.label(RichText::new("Target folder").size(12.0).color(MUTED));
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 90.0).max(200.0);
                ui.add_sized(
                    [width, 26.0],
                    TextEdit::singleline(&mut state.install_target),
                );
                if ui.button("Folder...").clicked() {
                    browse = true;
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{} files: {}",
                    plan.files.len(),
                    truncate(&plan.files.join(", "), 140)
                ))
                .size(11.5)
                .color(MUTED),
            );
            if !existing.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} of these files already exist in the target and will be replaced: {}",
                        existing.len(),
                        truncate(&existing.join(", "), 120)
                    ))
                    .size(11.5)
                    .color(AMBER),
                );
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("Uninstall removes only the files recorded by Lucid.")
                    .size(11.0)
                    .color(MUTED),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !state.install_target.trim().is_empty(),
                        egui::Button::new("Install"),
                    )
                    .clicked()
                {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if browse {
        let start = if target_path.is_dir() {
            target_path
        } else {
            model::home_dir()
        };
        if let Some(path) = util::pick_folder(&start) {
            state.install_target = path;
        }
    }
    if confirm {
        state.actions.push(Action::ConfirmInstall {
            target: state.install_target.clone(),
        });
    } else if cancel {
        state.actions.push(Action::CancelInstall);
    }
}
