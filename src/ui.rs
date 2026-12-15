//! The entire window: background, build selection, generated option form,
//! shared saves controls, log and the modal dialogs.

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
pub const BG_BYTES: &[u8] = include_bytes!("../launcher-bg.jpg");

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
    pub bg_tex: Option<TextureHandle>,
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
            bg_tex: load_texture(ctx, "launcher-bg", BG_BYTES),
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
        egui::CentralPanel::default().show(ctx, |ui| {
            paint_background(ui, state);
            draw_splash(ui, state);
        });
        draw_alert(ctx, state);
        return;
    }

    egui::TopBottomPanel::top("top-bar").show(ctx, |ui| {
        draw_top_bar(ui, state);
    });

    if !state.sidebar_collapsed {
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(170.0)
            .width_range(130.0..=280.0)
            .show(ctx, |ui| {
                draw_sidebar(ui, core, state);
            });
    }

    egui::CentralPanel::default().show(ctx, |ui| {
        paint_background(ui, state);

        let reserved = 200.0;
        let form_height = (ui.available_height() - reserved).max(220.0);
        egui::ScrollArea::vertical()
            .id_salt("form-scroll")
            .max_height(form_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if state.show_settings {
                    draw_settings(ui, core, state);
                } else {
                    draw_form(ui, core, state);
                }
            });

        ui.add_space(6.0);
        draw_log(ui, state);
    });

    draw_alert(ctx, state);
    draw_update(ctx, state);
    draw_restore(ctx, core, state);
    draw_add_build(ctx, state);
}

fn draw_top_bar(ui: &mut egui::Ui, state: &mut UiState) {
    ui.horizontal(|ui| {
        let toggle_label = if state.sidebar_collapsed {
            "Show Sidebar"
        } else {
            "Hide Sidebar"
        };
        if ui.button(toggle_label).clicked() {
            state.sidebar_collapsed = !state.sidebar_collapsed;
        }
        ui.label(RichText::new("VI Launcher").strong());
    });
}

fn draw_sidebar(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    ui.add_space(4.0);
    ui.label(RichText::new("Builds").strong());
    ui.add_space(4.0);

    let current = core.settings.current_build.clone();
    for build in &core.builds {
        let selected = build.id == current;
        let response = ui.selectable_label(selected, &build.name);
        if response.clicked() && !selected {
            state.actions.push(Action::SwitchBuild(build.id.clone()));
        }
    }

    ui.add_space(6.0);
    if ui.button("Add Build...").clicked() {
        state.actions.push(Action::AddBuildStart);
    }

    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.separator();
        let selected = state.show_settings;
        if ui.selectable_label(selected, "Settings").clicked() {
            state.show_settings = !state.show_settings;
        }
    });
}

fn draw_settings(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    ui.label(RichText::new("Settings").strong());
    ui.add_space(6.0);

    let mut mangohud = core.settings.mangohud;
    let mut mangohud_config = core.settings.mangohud_config.clone();
    let mut drpc = core.settings.drpc;
    let mut backup_keep = core.settings.backup_keep;
    let mut backup_before = core.settings.backup_before_launch;

    section(ui, "Overlay", |ui| {
        ui.checkbox(&mut mangohud, "MangoHud");
        ui.horizontal(|ui| {
            ui.label("Config:");
            let width = (ui.available_width() - 10.0).max(200.0);
            ui.add_sized(
                [width, 22.0],
                TextEdit::singleline(&mut mangohud_config).hint_text("fps,frametime"),
            );
        });
    });

    ui.add_space(8.0);
    section(ui, "Save files", |ui| {
        ui.horizontal(|ui| {
            ui.label("Keep backups:");
            ui.add(egui::DragValue::new(&mut backup_keep).range(1..=200));
        });
        ui.checkbox(&mut backup_before, "Backup before launch");
    });

    ui.add_space(8.0);
    section(ui, "Integration", |ui| {
        if ui.checkbox(&mut drpc, "Discord Rich Presence").changed() {
            state.actions.push(Action::DrpcToggled(drpc));
        }
    });

    ui.add_space(10.0);
    if ui.button("Save Settings").clicked() {
        state.actions.push(Action::Save);
    }

    core.settings.mangohud = mangohud;
    core.settings.mangohud_config = mangohud_config;
    core.settings.backup_keep = backup_keep;
    core.settings.backup_before_launch = backup_before;
    core.settings.drpc = drpc;
}

fn paint_background(ui: &mut egui::Ui, state: &UiState) {
    let rect = ui.max_rect();
    if let Some(texture) = &state.bg_tex {
        let size = texture.size_vec2();
        if size.x > 0.0 && size.y > 0.0 {
            let scale = (rect.width() / size.x).max(rect.height() / size.y);
            let draw_size = size * scale;
            let image_rect = egui::Rect::from_center_size(rect.center(), draw_size);
            ui.painter().image(
                texture.id(),
                image_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
    ui.painter().rect_filled(
        rect,
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(12, 12, 18, 178),
    );
}

fn draw_splash(ui: &mut egui::Ui, state: &mut UiState) {
    let rect = ui.max_rect();
    let mut image_bottom = rect.center().y;
    if let Some(texture) = &state.splash_tex {
        let size = texture.size_vec2();
        if size.x > 0.0 && size.y > 0.0 {
            let scale = ((rect.width() * 0.72) / size.x)
                .min((rect.height() * 0.70) / size.y)
                .min(1.0);
            let draw_size = size * scale;
            let image_rect =
                egui::Rect::from_center_size(rect.center() - egui::vec2(0.0, 12.0), draw_size);
            ui.painter().image(
                texture.id(),
                image_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            image_bottom = image_rect.max.y;
        }
    }
    ui.painter().text(
        egui::pos2(rect.center().x, image_bottom + 12.0),
        Align2::CENTER_TOP,
        "Launching... (click to dismiss)",
        FontId::proportional(13.0),
        Color32::from_gray(220),
    );

    let response = ui.interact(rect, egui::Id::new("vi-splash"), egui::Sense::click());
    if response.clicked() {
        state.splash = false;
        state.splash_started = None;
    }
    if state
        .splash_started
        .map(|start| start.elapsed() > Duration::from_secs(30 * 60))
        .unwrap_or(false)
    {
        state.splash = false;
        state.splash_started = None;
    }
    ui.ctx().request_repaint_after(Duration::from_millis(500));
}

fn section<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(15, 15, 20, 190))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(255, 255, 255, 42),
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.label(RichText::new(title).strong());
            ui.add_space(4.0);
            add(ui)
        })
        .inner
}

fn draw_form(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    let Some(build) = core.active_build().cloned() else {
        ui.label("No builds in the registry.");
        if ui.button("Open config folder").clicked() {
            let _ = util::open_path(&core.config_dir);
        }
        return;
    };

    let build_id = build.id.clone();
    let mut game_path = core.settings.game_path.clone();
    let mut saves_path = core.settings.saves_dir.clone();
    let meta = state.meta.clone();
    let protons = state.protons.clone();

    ui.horizontal(|ui| {
        ui.label(RichText::new(&build.name).strong());

        if let Some(meta) = &meta {
            let color = if meta.run_missing {
                Color32::from_rgb(240, 168, 168)
            } else {
                Color32::from_rgb(190, 190, 202)
            };
            let mut text = String::new();
            if !meta.version.is_empty() {
                text.push_str(&meta.version);
                text.push_str("  |  ");
            }
            text.push_str(&meta.path);
            if meta.run_missing {
                text.push_str("  |  run.sh missing");
            }
            ui.label(RichText::new(text).color(color).small());
        }

        if ui.button("Open Folder").clicked() {
            state.actions.push(Action::OpenBuild);
        }
    });

    ui.add_space(8.0);

    let vals: &mut BuildValues = core.settings.builds.entry(build_id.clone()).or_default();

    section(ui, "Game and runner", |ui| {
        ui.horizontal(|ui| {
            ui.label("Game exe / dir:");
            let width = (ui.available_width() - 150.0).max(120.0);
            ui.add_sized(
                [width, 22.0],
                TextEdit::singleline(&mut game_path)
                    .hint_text("game_scarlett_master.exe or its folder"),
            );
            if ui.button("Exe...").clicked() {
                state.actions.push(Action::BrowseGameExe);
            }
            if ui.button("Dir...").clicked() {
                state.actions.push(Action::BrowseGameDir);
            }
        });

        if let Some(runner_env) = build.runner_env.as_deref() {
            if !runner_env.trim().is_empty() && !build.runners.is_empty() {
                ui.horizontal(|ui| {
                    ui.label("Runner:");
                    let mut runner = if vals.runner.trim().is_empty() {
                        build.runners[0].clone()
                    } else {
                        vals.runner.clone()
                    };
                    egui::ComboBox::from_id_salt("runner-select")
                        .width(140.0)
                        .selected_text(runner.clone())
                        .show_ui(ui, |ui| {
                            for candidate in &build.runners {
                                ui.selectable_value(&mut runner, candidate.clone(), candidate);
                            }
                        });
                    if runner != vals.runner {
                        vals.runner = runner;
                    }
                    ui.label(RichText::new(format!("via {runner_env}")).small());
                });
            }
        }

        ui.horizontal(|ui| {
            ui.label("Proton:");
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
                    for proton in &protons {
                        ui.selectable_value(&mut selected, proton.clone(), proton);
                    }
                    if !vals.proton.trim().is_empty()
                        && !protons.iter().any(|proton| proton == &vals.proton)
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

        ui.horizontal(|ui| {
            ui.label("Wine prefix:");
            let width = (ui.available_width() - 70.0).max(120.0);
            ui.add_sized(
                [width, 22.0],
                TextEdit::singleline(&mut vals.prefix).hint_text(&build.prefix_default),
            );
            if ui.button("Dir...").clicked() {
                state.actions.push(Action::BrowsePrefix);
            }
        });
    });

    if !build.options.is_empty() {
        ui.add_space(8.0);
        section(ui, "Build options", |ui| {
            egui::Grid::new("build-options")
                .num_columns(2)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for option in &build.options {
                        draw_option(ui, &build, vals, option, state);
                    }
                });
        });
    }

    ui.add_space(8.0);
    section(ui, "Advanced (this build)", |ui| {
        egui::Grid::new("advanced-grid")
            .num_columns(2)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                ui.label("Extra args:");
                let width = (ui.available_width() - 10.0).max(160.0);
                ui.add_sized(
                    [width, 22.0],
                    TextEdit::singleline(&mut vals.extra_args)
                        .hint_text("Extra layer flags, e.g. --stream-budget 8000"),
                );
                ui.end_row();

                ui.label("Extra env:");
                ui.add_sized(
                    [width, 22.0],
                    TextEdit::singleline(&mut vals.extra_env)
                        .hint_text("One KEY=value, e.g. MANGOHUD_CONFIG=fps,frametime"),
                );
                ui.end_row();
            });
    });

    ui.add_space(8.0);
    section(ui, "Save files (shared by every build)", |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 150.0).max(120.0);
            let response = ui.add_sized(
                [width, 22.0],
                TextEdit::singleline(&mut saves_path).hint_text("Shared LARP_LINUX_DATA folder"),
            );
            if response.lost_focus() && response.changed() {
                state.actions.push(Action::SaveDirty);
            }
            if ui.button("Dir...").clicked() {
                state.actions.push(Action::BrowseSaves);
            }
            if ui.button("Open").clicked() {
                state.actions.push(Action::OpenSaves);
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Backup Now").clicked() {
                state.actions.push(Action::BackupNow);
            }
            if ui.button("Restore...").clicked() {
                state.actions.push(Action::RestorePrompt);
            }
            ui.label(
                RichText::new(
                    state
                        .saves_info
                        .as_deref()
                        .unwrap_or("Reading save folder..."),
                )
                .small()
                .color(Color32::from_rgb(190, 190, 202)),
            );
        });
    });

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let launch = egui::Button::new(RichText::new("Launch Game").size(15.0))
            .min_size(egui::vec2(150.0, 34.0));
        if ui.add_enabled(!state.running, launch).clicked() {
            state.actions.push(Action::Launch);
        }
        if ui
            .add_enabled(
                state.running,
                egui::Button::new("Stop").min_size(egui::vec2(80.0, 34.0)),
            )
            .clicked()
        {
            state.actions.push(Action::Stop);
        }
        if ui
            .add_enabled(
                !state.running,
                egui::Button::new("Dry Run").min_size(egui::vec2(90.0, 34.0)),
            )
            .clicked()
        {
            state.actions.push(Action::DryRun);
        }
        if ui.button("Save Settings").clicked() {
            state.actions.push(Action::Save);
        }
    });

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!state.running, egui::Button::new("Check Setup"))
            .clicked()
        {
            state.actions.push(Action::CheckSetup);
        }
        let supports_install = meta
            .as_ref()
            .map(|meta| meta.supports_install)
            .unwrap_or(false);
        if supports_install
            && ui
                .add_enabled(!state.running, egui::Button::new("Install Shader Compiler"))
                .clicked()
        {
            state.actions.push(Action::InstallCompiler);
        }
        let has_update = meta.as_ref().map(|meta| meta.has_update).unwrap_or(false);
        if ui
            .add_enabled(
                !state.running && has_update,
                egui::Button::new("Update Build"),
            )
            .clicked()
        {
            state.actions.push(Action::Update);
        }
        if ui.button("Clear Log").clicked() {
            state.log.clear();
        }
    });

    core.settings.game_path = game_path;
    core.settings.saves_dir = saves_path;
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
            if ui.checkbox(&mut checked, label).changed() {
                vals.options
                    .insert(option.key.clone(), Value::Bool(checked));
            }
            ui.end_row();
        }
        "env-dir" => {
            ui.label(label);
            ui.horizontal(|ui| {
                let mut text = model::value_as_string(&current);
                let width = (ui.available_width() - 80.0).max(80.0);
                if ui
                    .add_sized([width, 22.0], TextEdit::singleline(&mut text))
                    .changed()
                {
                    vals.options
                        .insert(option.key.clone(), Value::String(text.clone()));
                }
                if ui.button("Dir...").clicked() {
                    state.actions.push(Action::BrowseOption(option.key.clone()));
                }
            });
            ui.end_row();
        }
        "env-text" => {
            ui.label(label);
            let mut text = model::value_as_string(&current);
            let width = (ui.available_width() - 10.0).max(160.0);
            if ui
                .add_sized([width, 22.0], TextEdit::singleline(&mut text))
                .changed()
            {
                vals.options
                    .insert(option.key.clone(), Value::String(text.clone()));
            }
            ui.end_row();
        }
        _ => {
            ui.label(label);
            let mut text = model::value_as_string(&current);
            let display = if text.trim().is_empty() {
                "default".to_string()
            } else {
                text.clone()
            };
            egui::ComboBox::from_id_salt(format!("option-{}", option.key))
                .width(220.0)
                .selected_text(display)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut text, String::new(), "default");
                    for value in &option.values {
                        if !value.is_empty() {
                            ui.selectable_value(&mut text, value.clone(), value);
                        }
                    }
                    if !text.trim().is_empty() && !option.values.iter().any(|value| value == &text)
                    {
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

fn draw_log(ui: &mut egui::Ui, state: &mut UiState) {
    let height = ui.available_height().max(80.0);
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(10, 10, 16, 215))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(255, 255, 255, 30),
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            let inner_height = (height - 12.0).max(60.0);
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
                                    .color(Color32::from_rgb(228, 228, 235)),
                            )
                            .selectable(true),
                        );
                    }
                });
        });
    ui.label(
        RichText::new(&state.status)
            .small()
            .color(Color32::from_rgb(180, 195, 215)),
    );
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
            .map(|name| name.to_string_lossy().into_owned())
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
                                    .map(|name| name.to_string_lossy().into_owned())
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
                    [280.0, 22.0],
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
                if ui.button("Choose Folder...").clicked() {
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
