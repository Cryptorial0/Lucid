//! The window: a quiet library rail, a hero for the selected build, underline
//! tabs, a settings page and a terminal-style output drawer.

use crate::model::{self, Build, BuildOption, BuildValues};
use crate::saves::BackupEntry;
use crate::updater::UpdateInfo;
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
    Saves,
}

#[derive(Clone, Debug)]
pub struct BuildMeta {
    pub version: String,
    pub path: String,
    pub run_missing: bool,
    pub supports_install: bool,
    pub has_update: bool,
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
    SaveDirty,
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
    draw_restore(ctx, core, state);
    draw_add_build(ctx, state);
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
        let selected = build.id == current && !state.show_settings;
        let sel_t = animate_bool(
            ui.ctx(),
            egui::Id::new(("rail-sel", build.id.as_str())),
            selected,
            0.24,
        );
        let values = core.values(&build.id);
        let version = model::build_version(build, &values);
        let run_missing = !model::build_linux_dir(build, &values)
            .join("run.sh")
            .is_file();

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
                    let sub = if run_missing {
                        "not installed".to_string()
                    } else if version.is_empty() {
                        "installed".to_string()
                    } else {
                        version
                    };
                    ui.label(RichText::new(sub).size(11.0).color(if run_missing {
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
            ui.label(
                RichText::new("run.sh is missing. Fix the path or reinstall this build.")
                    .size(12.0)
                    .color(AMBER),
            );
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
            (Tab::Saves, "Saves"),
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
        Tab::Saves => 2.0,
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
                Tab::Saves => draw_saves(ui, core, state),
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

fn draw_overview(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let build_id = build.id.clone();
    let mut game_path = core.settings.game_path.clone();
    let protons = state.protons.clone();
    let meta = state.meta.clone();
    let vals: &mut BuildValues = core.settings.builds.entry(build_id.clone()).or_default();

    group_title(ui, "Game");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 150.0).max(120.0);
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
    ui.add_space(12.0);
    hairline(ui);
    ui.add_space(12.0);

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
                if !vals.proton.trim().is_empty() && !protons.iter().any(|p| p == &vals.proton) {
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

    group_title(ui, "Maintenance");
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!state.running, egui::Button::new("Check setup"))
            .clicked()
        {
            state.actions.push(Action::CheckSetup);
        }
        let supports_install = meta.as_ref().map(|m| m.supports_install).unwrap_or(false);
        if supports_install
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

    core.settings.game_path = game_path;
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
        });
    ui.add_space(12.0);
    if ui.button("Save settings").clicked() {
        state.actions.push(Action::Save);
    }
}

fn draw_saves(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    let mut saves_path = core.settings.saves_dir.clone();
    group_title(ui, "Shared save folder");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 150.0).max(120.0);
        let resp = ui.add_sized(
            [width, 26.0],
            TextEdit::singleline(&mut saves_path).hint_text("Shared data folder"),
        );
        if resp.lost_focus() && resp.changed() {
            state.actions.push(Action::SaveDirty);
        }
        if ui.button("Folder...").clicked() {
            state.actions.push(Action::BrowseSaves);
        }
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
    core.settings.saves_dir = saves_path;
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

    let mut mangohud = core.settings.mangohud;
    let mut mangohud_config = core.settings.mangohud_config.clone();
    let mut drpc = core.settings.drpc;
    let mut backup_keep = core.settings.backup_keep;
    let mut backup_before = core.settings.backup_before_launch;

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
    ui.add_space(16.0);
    if ui.button("Save settings").clicked() {
        state.actions.push(Action::Save);
    }

    core.settings.mangohud = mangohud;
    core.settings.mangohud_config = mangohud_config;
    core.settings.backup_keep = backup_keep;
    core.settings.backup_before_launch = backup_before;
    core.settings.drpc = drpc;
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
        "env-check" => {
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
