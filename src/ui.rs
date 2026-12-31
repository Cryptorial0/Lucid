//! The window: a quiet library rail, a hero for the selected build, underline
//! tabs, a settings page and a terminal-style output drawer.

use crate::model::{self, Build, BuildOption, BuildValues};
use crate::portwatch::{self, InstallPlan};
use crate::saves::BackupEntry;
use crate::servers::{self, ServersView};
use crate::updater::{SelfUpdateInfo, UpdateInfo};
use crate::util;
use crate::Core;
use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, FontId, Margin, RichText, Stroke, TextEdit, TextureHandle,
    TextureOptions,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SPLASH_BYTES: &[u8] = include_bytes!("../splash.png");
pub const APP_ICON_BYTES: &[u8] = include_bytes!("../icon.png");
const HERO_BANNER_BYTES: &[u8] = include_bytes!("../assets/banners/hero.jpg");
const NIGHT_BANNER_BYTES: &[u8] = include_bytes!("../assets/banners/build-night.jpg");
const ICON_LARP: &[u8] = include_bytes!("../assets/icons/larp.png");
const ICON_LARP_AMD: &[u8] = include_bytes!("../assets/icons/larp-amd.png");
const ICON_LARP_SANDWICH: &[u8] = include_bytes!("../assets/icons/larp-sandwich-native.png");
const ICON_VODKA_CONTINUED: &[u8] = include_bytes!("../assets/icons/vodka-continued.png");
const ICON_TEQUILA: &[u8] = include_bytes!("../assets/icons/tequila.png");
const ICON_VODKA_RDNA: &[u8] = include_bytes!("../assets/icons/vodka-rdna.png");
const ICON_DARNER: &[u8] = include_bytes!("../assets/icons/darner.png");
const ICON_SUSPECT: &[u8] = include_bytes!("../assets/icons/suspect.png");
const ICON_COROQ: &[u8] = include_bytes!("../assets/icons/coroq.png");
const ICON_PENGVIN: &[u8] = include_bytes!("../assets/icons/pengvin.png");

const MEDIA_MAX_IN_FLIGHT: usize = 4;
const MEDIA_MAX_BYTES: u64 = 2 * 1024 * 1024;

pub struct MediaCache {
    cache_dir: Option<PathBuf>,
    textures: HashMap<String, Option<TextureHandle>>,
    pending: HashSet<String>,
    in_flight: Arc<AtomicUsize>,
    tx: Sender<(String, Option<egui::ColorImage>)>,
    rx: Receiver<(String, Option<egui::ColorImage>)>,
}

impl Default for MediaCache {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cache_dir: None,
            textures: HashMap::new(),
            pending: HashSet::new(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            tx,
            rx,
        }
    }
}

fn fnv1a_hex(text: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn is_supported_media_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return false;
    }
    let path_part = lower.split(['?', '#']).next().unwrap_or("");
    !(path_part.ends_with(".svg") || path_part.ends_with(".gif") || path_part.ends_with(".webp"))
}

fn decode_thumbnail(bytes: &[u8], max_dim: u32) -> Option<egui::ColorImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > max_dim || img.height() > max_dim {
        img.thumbnail(max_dim, max_dim)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

impl MediaCache {
    pub fn set_dir(&mut self, dir: PathBuf) {
        let _ = std::fs::create_dir_all(&dir);
        self.cache_dir = Some(dir);
    }

    pub fn pump(&mut self, ctx: &egui::Context) {
        while let Ok((url, img_opt)) = self.rx.try_recv() {
            self.pending.remove(&url);
            let handle = img_opt.map(|color| {
                ctx.load_texture(format!("media-{}", fnv1a_hex(&url)), color, TextureOptions::LINEAR)
            });
            self.textures.insert(url, handle);
        }
    }

    pub fn get(&mut self, ctx: &egui::Context, url: &str, max_dim: u32) -> Option<TextureHandle> {
        let url = url.trim();
        if url.is_empty() || !is_supported_media_url(url) {
            return None;
        }
        if let Some(cached) = self.textures.get(url) {
            return cached.clone();
        }
        let cache_dir = self.cache_dir.clone()?;
        if self.pending.contains(url) {
            return None;
        }
        if self.in_flight.load(Ordering::Relaxed) >= MEDIA_MAX_IN_FLIGHT {
            return None;
        }
        self.pending.insert(url.to_string());
        self.in_flight.fetch_add(1, Ordering::Relaxed);
        let url_owned = url.to_string();
        let tx = self.tx.clone();
        let in_flight = self.in_flight.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let cache_path = cache_dir.join(format!("{}.img", fnv1a_hex(&url_owned)));
            let bytes = std::fs::read(&cache_path).ok().or_else(|| {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(6)))
                    .build()
                    .into();
                let resp = agent
                    .get(&url_owned)
                    .header("User-Agent", "lucid-launcher")
                    .call()
                    .ok()?;
                let mut data = Vec::new();
                std::io::Read::read_to_end(
                    &mut resp.into_body().into_reader().take(MEDIA_MAX_BYTES),
                    &mut data,
                )
                .ok()?;
                if data.len() as u64 >= MEDIA_MAX_BYTES {
                    return None;
                }
                let _ = std::fs::write(&cache_path, &data);
                Some(data)
            });
            let decoded = bytes.and_then(|b| decode_thumbnail(&b, max_dim));
            let _ = tx.send((url_owned, decoded));
            in_flight.fetch_sub(1, Ordering::Relaxed);
            ctx_clone.request_repaint();
        });
        None
    }
}

// Warm charcoal surfaces, one sunset accent, crisp semantic pill tints.
pub const BG: Color32 = Color32::from_rgb(20, 18, 22);
pub const TERMINAL_BG: Color32 = Color32::from_rgb(16, 15, 18);
pub const TERMINAL_TEXT: Color32 = Color32::from_rgb(210, 208, 214);
pub const SURFACE: Color32 = Color32::from_rgb(28, 26, 32);
pub const RAISED: Color32 = Color32::from_rgb(35, 33, 40);
pub const SURFACE_HOVER: Color32 = Color32::from_rgb(34, 32, 40);
pub const ACTIVE_BG: Color32 = Color32::from_rgb(52, 50, 58);
pub const HAIRLINE: Color32 = Color32::from_rgb(46, 44, 52);
pub const CARD_BORDER: Color32 = Color32::from_rgb(56, 53, 66);
pub const TEXT: Color32 = Color32::from_rgb(237, 234, 228);
pub const MUTED: Color32 = Color32::from_rgb(154, 150, 160);
pub const ACCENT: Color32 = Color32::from_rgb(255, 107, 94);
pub const ACCENT_INK: Color32 = Color32::from_rgb(24, 16, 14);
pub const ACCENT_TILE_BG: Color32 = Color32::from_rgb(72, 46, 49);
pub const DANGER: Color32 = Color32::from_rgb(255, 107, 94);
pub const DANGER_INK: Color32 = Color32::from_rgb(24, 16, 14);
pub const AMBER: Color32 = Color32::from_rgb(224, 160, 60);
pub const SUCCESS: Color32 = Color32::from_rgb(106, 214, 158);
pub const BLUE: Color32 = Color32::from_rgb(112, 178, 245);
pub const NVIDIA_GREEN: Color32 = Color32::from_rgb(138, 212, 92);
pub const AMD_RED: Color32 = Color32::from_rgb(245, 118, 104);
pub const INTEL_CYAN: Color32 = Color32::from_rgb(96, 186, 232);

// Concentric corner radii: outer cards wrap inner tiles/rows and compact controls.
pub const RADIUS_CARD: u8 = 12;
pub const RADIUS_INNER: u8 = 8;
pub const RADIUS_CONTROL: u8 = 6;
pub const RADIUS_PILL: u8 = 14;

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

fn font_family_or_prop(ctx: &egui::Context, name: &'static str) -> egui::FontFamily {
    let target = egui::FontFamily::Name(name.into());
    let exists = ctx.fonts(|f| f.families().contains(&target));
    if exists {
        target
    } else {
        egui::FontFamily::Proportional
    }
}

fn font_bold(ctx: &egui::Context, size: f32) -> FontId {
    FontId::new(size, font_family_or_prop(ctx, "ui-bold"))
}

fn font_semibold(ctx: &egui::Context, size: f32) -> FontId {
    FontId::new(size, font_family_or_prop(ctx, "ui-semibold"))
}

fn text_bold(ctx: &egui::Context, text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(font_bold(ctx, size))
}

fn text_semibold(ctx: &egui::Context, text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(font_semibold(ctx, size))
}

fn two_columns<T>(
    ui: &mut egui::Ui,
    data: &mut T,
    left_w: f32,
    gap: f32,
    right_w: f32,
    add_left: impl FnOnce(&mut egui::Ui, &mut T),
    add_right: impl FnOnce(&mut egui::Ui, &mut T),
) {
    let top_left = ui.cursor().min;
    let left_max = egui::Rect::from_min_size(top_left, egui::vec2(left_w, f32::INFINITY));
    let right_max = egui::Rect::from_min_size(
        egui::pos2(top_left.x + left_w + gap, top_left.y),
        egui::vec2(right_w, f32::INFINITY),
    );
    let layout = egui::Layout::top_down(egui::Align::Min);
    let left_resp = ui.scope_builder(
        egui::UiBuilder::new().max_rect(left_max).layout(layout),
        |ui| {
            ui.set_width(left_w);
            add_left(ui, data);
        },
    );
    let right_resp = ui.scope_builder(
        egui::UiBuilder::new().max_rect(right_max).layout(layout),
        |ui| {
            ui.set_width(right_w);
            add_right(ui, data);
        },
    );
    let height = left_resp
        .response
        .rect
        .height()
        .max(right_resp.response.rect.height());
    ui.advance_cursor_after_rect(egui::Rect::from_min_size(
        top_left,
        egui::vec2(left_w + gap + right_w, height),
    ));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Play,
    Options,
    Mods,
    Saves,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Tracker,
    Build,
    Servers,
    Settings,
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
    pub action: Option<(String, Action)>,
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
    AutoUpdateToggled(bool),
    RestartSelf,
    DownloadBuild {
        build_id: String,
    },
    InstallBuild {
        build_id: String,
    },
    DeleteBuild {
        build_id: String,
        remove_entry: bool,
        delete_unshared: bool,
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
    SkipLauncherToggled(bool),
    AddBuildStart,
    AddBuildPickFolder,
    SuggestLauncher(String),
    AddBuildConfirm {
        path: PathBuf,
        name: String,
        template: String,
    },
    OpenUrl(String),
    PortwatchRefresh,
    OpenServers,
    ServersRefresh,
    JoinServer(String),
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
    pub game_running: bool,
    pub splash: bool,
    pub splash_started: Option<Instant>,
    pub pid: Arc<Mutex<Option<u32>>>,
    pub splash_tex: Option<TextureHandle>,
    pub app_icon: Option<TextureHandle>,
    pub hero_banner: Option<TextureHandle>,
    pub night_banner: Option<TextureHandle>,
    pub build_icons: BTreeMap<String, TextureHandle>,
    pub media: MediaCache,
    pub protons: Vec<String>,
    pub actions: Vec<Action>,
    pub alert: Option<Alert>,
    pub restore_open: bool,
    pub restore_entries: Vec<BackupEntry>,
    pub restore_confirm: Option<PathBuf>,
    pub pending_update: Option<UpdateInfo>,
    pub pending_self_update: Option<SelfUpdateInfo>,
    pub self_updating: bool,
    pub self_update_installed: Option<String>,
    pub self_update_target: Option<PathBuf>,
    pub system_profile: Option<crate::sysinfo::SystemProfile>,
    pub download_prompt: Option<String>,
    pub downloading_build: Option<String>,
    pub install_prompt: Option<String>,
    pub installing_build: Option<String>,
    pub updating_build: Option<String>,
    pub delete_prompt: Option<String>,
    pub delete_remove_entry: bool,
    pub delete_unshared: bool,
    pub deleting_build: Option<String>,
    pub add_build: Option<AddBuildDraft>,
    pub saves_info: Option<String>,
    pub saves_info_pending: bool,
    pub meta: Option<BuildMeta>,
    pub drpc_stop: Option<Arc<AtomicBool>>,
    pub drpc_active: bool,
    pub pending_launch: bool,
    pub sidebar_collapsed: bool,
    pub page: Page,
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
    pub tracker_linux_only: bool,
    pub installing_mod: Option<String>,
    pub install_plan: Option<InstallPlan>,
    pub install_target: String,
    pub installed: portwatch::InstalledFile,
    pub servers: ServersView,
}

impl UiState {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            log: String::new(),
            status: "Ready".to_string(),
            running: false,
            game_running: false,
            splash: false,
            splash_started: None,
            pid: Arc::new(Mutex::new(None)),
            splash_tex: load_texture(ctx, "splash", SPLASH_BYTES),
            app_icon: load_texture(ctx, "app-icon", APP_ICON_BYTES),
            hero_banner: load_texture(ctx, "hero-banner", HERO_BANNER_BYTES),
            night_banner: load_texture(ctx, "night-banner", NIGHT_BANNER_BYTES),
            build_icons: load_default_build_icons(ctx),
            media: MediaCache::default(),
            protons: model::detect_protons(),
            actions: Vec::new(),
            alert: None,
            restore_open: false,
            restore_entries: Vec::new(),
            restore_confirm: None,
            pending_update: None,
            pending_self_update: None,
            self_updating: false,
            self_update_installed: None,
            self_update_target: None,
            system_profile: None,
            download_prompt: None,
            downloading_build: None,
            install_prompt: None,
            installing_build: None,
            updating_build: None,
            delete_prompt: None,
            delete_remove_entry: false,
            delete_unshared: true,
            deleting_build: None,
            add_build: None,
            saves_info: None,
            saves_info_pending: false,
            meta: None,
            drpc_stop: None,
            drpc_active: false,
            pending_launch: false,
            sidebar_collapsed: false,
            page: Page::Tracker,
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
            tracker_linux_only: false,
            installing_mod: None,
            install_plan: None,
            install_target: String::new(),
            installed: portwatch::InstalledFile::default(),
            servers: ServersView::default(),
        }
    }

    pub fn set_media_dir(&mut self, dir: PathBuf) {
        self.media.set_dir(dir);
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

fn load_default_build_icons(ctx: &egui::Context) -> BTreeMap<String, TextureHandle> {
    let mut map = BTreeMap::new();
    for (id, bytes) in [
        ("larp", ICON_LARP),
        ("larp-amd", ICON_LARP_AMD),
        ("larp-sandwich-native", ICON_LARP_SANDWICH),
        ("vodka-continued", ICON_VODKA_CONTINUED),
        ("tequila", ICON_TEQUILA),
        ("vodka-rdna", ICON_VODKA_RDNA),
        ("darner", ICON_DARNER),
        ("suspect", ICON_SUSPECT),
        ("coroq", ICON_COROQ),
        ("pengvin", ICON_PENGVIN),
    ] {
        if let Some(tex) = load_texture(ctx, &format!("build-icon-{id}"), bytes) {
            map.insert(id.to_string(), tex);
        }
    }
    map
}

fn ensure_custom_build_icon(ctx: &egui::Context, state: &mut UiState, build: &Build) {
    let path_str = build.icon.trim();
    if path_str.is_empty() || state.build_icons.contains_key(&build.id) {
        return;
    }
    let path = model::expand(path_str);
    if let Ok(bytes) = std::fs::read(&path) {
        if let Some(tex) = load_texture(ctx, &format!("build-icon-{}", build.id), &bytes) {
            state.build_icons.insert(build.id.clone(), tex);
        }
    }
}

fn draw_build_icon(
    ui: &mut egui::Ui,
    state: &UiState,
    build: &Build,
    size: f32,
    sel_t: f32,
    border: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let radius = CornerRadius::same(if size >= 40.0 {
        RADIUS_INNER
    } else {
        RADIUS_CONTROL
    });
    if let Some(tex) = state.build_icons.get(&build.id) {
        ui.painter().rect_filled(rect, radius, SURFACE);
        egui::Image::new(tex)
            .fit_to_exact_size(egui::vec2(size, size))
            .corner_radius(radius)
            .paint_at(ui, rect);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
    } else {
        let letter = build
            .name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        ui.painter()
            .rect_filled(rect, radius, lerp_color(RAISED, ACCENT_TILE_BG, sel_t));
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            letter,
            FontId::proportional(size * 0.46),
            lerp_color(MUTED, ACCENT, sel_t),
        );
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
    }
}

fn draw_tracker_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let bar_w = 3.2;
    let gap = 2.4;
    let bottom = c.y + 6.5;
    for (i, h) in [6.0_f32, 10.0, 14.0].iter().enumerate() {
        let x = c.x - (1.5 * bar_w + gap) + (i as f32) * (bar_w + gap);
        let bar =
            egui::Rect::from_min_max(egui::pos2(x, bottom - h), egui::pos2(x + bar_w, bottom));
        ui.painter().rect_filled(bar, CornerRadius::same(1), color);
    }
}

fn draw_deck_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let outer = egui::Rect::from_center_size(c, egui::vec2(14.0, 14.0));
    ui.painter().rect_stroke(
        outer,
        CornerRadius::same(3),
        Stroke::new(1.5_f32, color),
        egui::StrokeKind::Inside,
    );
    let pts = vec![
        egui::pos2(c.x - 2.0, c.y - 3.2),
        egui::pos2(c.x + 3.4, c.y),
        egui::pos2(c.x - 2.0, c.y + 3.2),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn draw_servers_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, color);
    for dy in [-3.9_f32, 3.9] {
        let unit = egui::Rect::from_center_size(
            egui::pos2(c.x, c.y + dy),
            egui::vec2(15.0, 6.6),
        );
        ui.painter()
            .rect_stroke(unit, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
        ui.painter()
            .circle_filled(egui::pos2(unit.left() + 3.8, unit.center().y), 1.1, color);
        ui.painter().line_segment(
            [
                egui::pos2(c.x + 0.5, unit.center().y),
                egui::pos2(unit.right() - 3.2, unit.center().y),
            ],
            Stroke::new(1.2_f32, color),
        );
    }
}

fn draw_terminal_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let stroke = Stroke::new(1.6_f32, color);
    ui.painter().line_segment(
        [egui::pos2(c.x - 5.5, c.y - 3.5), egui::pos2(c.x - 1.5, c.y)],
        stroke,
    );
    ui.painter().line_segment(
        [egui::pos2(c.x - 1.5, c.y), egui::pos2(c.x - 5.5, c.y + 3.5)],
        stroke,
    );
    ui.painter().line_segment(
        [egui::pos2(c.x + 0.5, c.y + 3.8), egui::pos2(c.x + 5.5, c.y + 3.8)],
        stroke,
    );
}

fn draw_sidebar_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let outer = egui::Rect::from_center_size(rect.center(), egui::vec2(14.0, 12.0));
    let stroke = Stroke::new(1.4_f32, color);
    ui.painter()
        .rect_stroke(outer, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
    let x = outer.left() + 4.8;
    ui.painter().line_segment(
        [egui::pos2(x, outer.top() + 1.0), egui::pos2(x, outer.bottom() - 1.0)],
        stroke,
    );
}

fn paint_banner_backdrop(
    painter: &egui::Painter,
    rect: egui::Rect,
    tex: &TextureHandle,
    base: Color32,
    _radius: CornerRadius,
    left_alpha: f32,
    right_alpha: f32,
) {
    let tex_size = tex.size_vec2();
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let rect_aspect = rect.width() / rect.height();
    let tex_aspect = tex_size.x / tex_size.y;
    let uv = if rect_aspect > tex_aspect {
        let vis_h = (tex_aspect / rect_aspect).clamp(0.0, 1.0);
        let pad = (1.0 - vis_h) * 0.5;
        egui::Rect::from_min_max(egui::pos2(0.0, pad), egui::pos2(1.0, 1.0 - pad))
    } else {
        let vis_w = (rect_aspect / tex_aspect).clamp(0.0, 1.0);
        let pad = (1.0 - vis_w) * 0.5;
        egui::Rect::from_min_max(egui::pos2(pad, 0.0), egui::pos2(1.0 - pad, 1.0))
    };
    let clipped = painter.with_clip_rect(rect);
    let mut img_mesh = egui::Mesh::with_texture(tex.id());
    img_mesh.add_rect_with_uv(rect, uv, Color32::WHITE);
    clipped.add(egui::Shape::mesh(img_mesh));
    // Smooth horizontal dark scrim so left-aligned typography stays high contrast.
    let mut scrim = egui::Mesh::default();
    let lc = with_alpha(base, left_alpha);
    let rc = with_alpha(base, right_alpha);
    let i0 = scrim.vertices.len() as u32;
    scrim.vertices.push(egui::epaint::Vertex {
        pos: rect.left_top(),
        uv: egui::pos2(0.0, 0.0),
        color: lc,
    });
    scrim.vertices.push(egui::epaint::Vertex {
        pos: rect.right_top(),
        uv: egui::pos2(1.0, 0.0),
        color: rc,
    });
    scrim.vertices.push(egui::epaint::Vertex {
        pos: rect.right_bottom(),
        uv: egui::pos2(1.0, 1.0),
        color: rc,
    });
    scrim.vertices.push(egui::epaint::Vertex {
        pos: rect.left_bottom(),
        uv: egui::pos2(0.0, 1.0),
        color: lc,
    });
    scrim.add_triangle(i0, i0 + 1, i0 + 2);
    scrim.add_triangle(i0, i0 + 2, i0 + 3);
    clipped.add(egui::Shape::mesh(scrim));
}

fn draw_star_glyph(painter: &egui::Painter, center: egui::Pos2, r: f32, color: Color32) {
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let angle = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::PI / 5.0;
        let rad = if i % 2 == 0 { r } else { r * 0.44 };
        pts.push(egui::pos2(
            center.x + angle.cos() * rad,
            center.y + angle.sin() * rad,
        ));
    }
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn draw_mini_windows_glyph(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let gap = 0.8;
    let s = 3.2;
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let min = egui::pos2(
            center.x + if dx < 0.0 { -s - gap * 0.5 } else { gap * 0.5 },
            center.y + if dy < 0.0 { -s - gap * 0.5 } else { gap * 0.5 },
        );
        painter.rect_filled(
            egui::Rect::from_min_size(min, egui::vec2(s, s)),
            CornerRadius::ZERO,
            color,
        );
    }
}

fn draw_mini_linux_glyph(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.2_f32, color);
    painter.circle_stroke(center, 3.6, stroke);
    painter.circle_filled(center, 1.3, color);
}

fn draw_mini_people_glyph(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    painter.circle_filled(egui::pos2(center.x - 1.6, center.y - 1.6), 1.7, color);
    painter.rect_filled(
        egui::Rect::from_center_size(
            egui::pos2(center.x - 1.6, center.y + 2.0),
            egui::vec2(4.4, 2.8),
        ),
        CornerRadius::same(1),
        color,
    );
    painter.circle_filled(
        egui::pos2(center.x + 2.2, center.y - 1.0),
        1.3,
        with_alpha(color, 0.72),
    );
    painter.rect_filled(
        egui::Rect::from_center_size(
            egui::pos2(center.x + 2.2, center.y + 2.1),
            egui::vec2(3.2, 2.2),
        ),
        CornerRadius::same(1),
        with_alpha(color, 0.72),
    );
}

fn draw_mini_bolt_glyph(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let pts = vec![
        egui::pos2(center.x + 0.8, center.y - 3.8),
        egui::pos2(center.x - 2.4, center.y + 0.4),
        egui::pos2(center.x + 0.1, center.y + 0.4),
        egui::pos2(center.x - 0.8, center.y + 3.8),
        egui::pos2(center.x + 2.4, center.y - 0.4),
        egui::pos2(center.x - 0.1, center.y - 0.4),
    ];
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn draw_mini_metric_bar(
    ui: &mut egui::Ui,
    label: &str,
    value: &str,
    fraction: f32,
    color: Color32,
    width: f32,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), egui::Sense::hover());
    ui.painter().text(
        egui::pos2(rect.left(), rect.top()),
        Align2::LEFT_TOP,
        label,
        FontId::proportional(10.5),
        MUTED,
    );
    ui.painter().text(
        egui::pos2(rect.right(), rect.top()),
        Align2::RIGHT_TOP,
        value,
        font_semibold(ui.ctx(), 10.5),
        TEXT,
    );
    let bar = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - 4.5),
        egui::pos2(rect.right(), rect.bottom()),
    );
    ui.painter()
        .rect_filled(bar, CornerRadius::same(2), RAISED);
    let fw = (bar.width() * fraction.clamp(0.0, 1.0)).max(0.0);
    if fw > 0.0 {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(bar.min, egui::vec2(fw, bar.height())),
            CornerRadius::same(2),
            color,
        );
    }
}

fn badge_with_icon(
    ui: &mut egui::Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
    draw_icon: impl FnOnce(&egui::Painter, egui::Pos2, Color32),
) {
    let font = font_semibold(ui.ctx(), 11.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let pad_x = 7.0;
    let pad_y = 3.0;
    let icon_w = 11.0;
    let size = egui::vec2(
        galley.size().x + pad_x * 2.0 + icon_w,
        (galley.size().y + pad_y * 2.0).ceil(),
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let radius = CornerRadius::same(RADIUS_CONTROL);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    draw_icon(
        ui.painter(),
        egui::pos2(rect.left() + pad_x + 3.5, rect.center().y),
        fg,
    );
    let text_pos = egui::pos2(
        rect.left() + pad_x + icon_w,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, fg);
}

fn draw_play_triangle(painter: &egui::Painter, center: egui::Pos2, size: f32, color: Color32) {
    let h = size * 0.5;
    let pts = vec![
        egui::pos2(center.x - h * 0.65, center.y - h * 0.85),
        egui::pos2(center.x + h * 0.95, center.y),
        egui::pos2(center.x - h * 0.65, center.y + h * 0.85),
    ];
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn draw_plus_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let half = 5.0;
    let stroke = Stroke::new(1.6_f32, color);
    ui.painter().line_segment(
        [egui::pos2(c.x - half, c.y), egui::pos2(c.x + half, c.y)],
        stroke,
    );
    ui.painter().line_segment(
        [egui::pos2(c.x, c.y - half), egui::pos2(c.x, c.y + half)],
        stroke,
    );
}

fn draw_sliders_glyph(ui: &mut egui::Ui, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let half = 5.5;
    let stroke = Stroke::new(1.4_f32, color);
    let y1 = c.y - 3.0;
    let y2 = c.y + 3.0;
    ui.painter().line_segment(
        [egui::pos2(c.x - half, y1), egui::pos2(c.x + half, y1)],
        stroke,
    );
    ui.painter().line_segment(
        [egui::pos2(c.x - half, y2), egui::pos2(c.x + half, y2)],
        stroke,
    );
    ui.painter()
        .circle_filled(egui::pos2(c.x + 2.0, y1), 2.1, color);
    ui.painter()
        .circle_filled(egui::pos2(c.x - 2.0, y2), 2.1, color);
}

fn toggle_switch(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, on: &mut bool) -> bool {
    let desired = egui::vec2(38.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = animate_bool(ui.ctx(), ui.make_persistent_id(id_salt), *on, 0.16);
    let bg = lerp_color(RAISED, ACCENT, t);
    let border = lerp_color(CARD_BORDER, ACCENT, t);
    let radius = CornerRadius::same(11);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let thumb_x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    let thumb_color = lerp_color(MUTED, ACCENT_INK, t);
    ui.painter()
        .circle_filled(egui::pos2(thumb_x, rect.center().y), 7.5, thumb_color);
    if resp.hovered() {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(12),
            Stroke::new(1.0_f32, with_alpha(TEXT, 0.22)),
            egui::StrokeKind::Outside,
        );
    }
    resp.changed()
}

fn badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32, border: Color32) {
    let font = font_semibold(ui.ctx(), 11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, fg);
    let pad_x = 7.0;
    let pad_y = 3.0;
    let size = egui::vec2(galley.size().x + pad_x * 2.0, (galley.size().y + pad_y * 2.0).ceil());
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let radius = CornerRadius::same(RADIUS_CONTROL);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let text_pos = egui::pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, fg);
}

fn tinted_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    badge(
        ui,
        text,
        color,
        with_alpha(color, 0.14),
        with_alpha(color, 0.42),
    );
}

fn platform_badge(ui: &mut egui::Ui, os: &str) {
    if os.eq_ignore_ascii_case("Linux") {
        badge_with_icon(
            ui,
            os,
            SUCCESS,
            with_alpha(SUCCESS, 0.14),
            with_alpha(SUCCESS, 0.42),
            draw_mini_linux_glyph,
        );
    } else if os.eq_ignore_ascii_case("Windows") {
        badge_with_icon(
            ui,
            os,
            BLUE,
            with_alpha(BLUE, 0.14),
            with_alpha(BLUE, 0.42),
            draw_mini_windows_glyph,
        );
    } else {
        tinted_badge(ui, os, MUTED);
    }
}

fn vendor_badge_declared(ui: &mut egui::Ui, vendor: &str, verified: bool) {
    let color = if vendor.eq_ignore_ascii_case("AMD") {
        AMD_RED
    } else if vendor.eq_ignore_ascii_case("NVIDIA") {
        NVIDIA_GREEN
    } else if vendor.eq_ignore_ascii_case("Intel") {
        INTEL_CYAN
    } else {
        MUTED
    };
    if verified {
        tinted_badge(ui, vendor, color);
    } else {
        badge(
            ui,
            vendor,
            color,
            Color32::TRANSPARENT,
            with_alpha(color, 0.32),
        );
    }
}

fn milestone_badge(ui: &mut egui::Ui, reached: &str) {
    let lower = reached.to_lowercase();
    let color = if lower.contains("playable") {
        SUCCESS
    } else if lower.contains("world") || lower.contains("menu") {
        AMBER
    } else {
        MUTED
    };
    tinted_badge(ui, reached, color);
}

fn accent_badge(ui: &mut egui::Ui, text: &str) {
    tinted_badge(ui, text, ACCENT);
}

fn filter_pill(ui: &mut egui::Ui, label: &str, active: &mut bool) {
    let fg = if *active { ACCENT } else { MUTED };
    let bg = if *active {
        with_alpha(ACCENT, 0.16)
    } else {
        RAISED
    };
    let stroke = if *active {
        Stroke::new(1.0_f32, with_alpha(ACCENT, 0.55))
    } else {
        Stroke::new(1.0_f32, HAIRLINE)
    };
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(fg))
            .fill(bg)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(RADIUS_PILL))
            .min_size(egui::vec2(0.0, 28.0)),
    );
    if resp.clicked() {
        *active = !*active;
    }
}

fn ranked_builds(snapshot: &portwatch::Snapshot) -> Vec<(&String, &portwatch::BuildStats)> {
    let mut ranked: Vec<(&String, &portwatch::BuildStats)> = snapshot
        .community
        .builds
        .iter()
        .filter(|(_, stats)| {
            stats.lab_score() > 0.0
                && !matches!(stats.status.as_str(), "retired" | "dead" | "dmca" | "held")
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.lab_score()
            .partial_cmp(&a.1.lab_score())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.display_testers().cmp(&a.1.display_testers()))
            .then_with(|| a.1.name.cmp(&b.1.name))
    });
    ranked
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

    // Far-left 56px activity dock: brand mark, main destinations, console drawer, utilities.
    egui::SidePanel::left("activity-dock")
        .resizable(false)
        .exact_width(56.0)
        .frame(
            egui::Frame::new()
                .fill(TERMINAL_BG)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .inner_margin(Margin::symmetric(8, 12)),
        )
        .show(ctx, |ui| draw_dock(ui, core, state));

    // Collapsible 216px grouped library drawer (Installed vs Available).
    if !state.sidebar_collapsed {
        egui::SidePanel::left("rail")
            .resizable(false)
            .exact_width(216.0)
            .frame(
                egui::Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .inner_margin(Margin::symmetric(10, 14)),
            )
            .show(ctx, |ui| draw_rail(ui, core, state));
    }

    let log_t = animate_bool(ctx, egui::Id::new("output-drawer"), state.log_open, 0.22);
    let busy_bar = state.installing_build.is_some()
        || state.downloading_build.is_some()
        || state.updating_build.is_some()
        || state.deleting_build.is_some()
        || state.self_updating
        || state.installing_mod.is_some();
    let drawer_height =
        26.0 + if busy_bar { 10.0 } else { 0.0 } + if log_t > 0.001 { 196.0 * log_t } else { 0.0 };
    egui::TopBottomPanel::bottom("output")
        .resizable(false)
        .exact_height(drawer_height + 14.0)
        .frame(
            egui::Frame::new()
                .fill(TERMINAL_BG)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .inner_margin(Margin::symmetric(20, 7)),
        )
        .show(ctx, |ui| draw_output(ui, state, log_t));

    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(BG)
                .inner_margin(Margin::symmetric(26, 20)),
        )
        .show(ctx, |ui| match state.page {
            Page::Tracker => draw_tracker_page(ui, core, state),
            Page::Settings => {
                egui::ScrollArea::vertical()
                    .id_salt("settings-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(820.0);
                        draw_settings(ui, core, state);
                    });
            }
            Page::Build => draw_build(ui, core, state),
            Page::Servers => draw_servers_page(ui, state),
        });

    draw_alert(ctx, state);
    draw_update(ctx, state);
    draw_self_update(ctx, state);
    draw_download_prompt(ctx, core, state);
    draw_install_prompt(ctx, core, state);
    draw_delete_prompt(ctx, core, state);
    draw_restore(ctx, core, state);
    draw_add_build(ctx, state);
    draw_install(ctx, state);
}

#[allow(clippy::too_many_arguments)]
fn dock_button(
    ui: &mut egui::Ui,
    id_salt: &'static str,
    tooltip: &str,
    active: bool,
    is_page: bool,
    dot: Option<Color32>,
    draw_glyph: impl FnOnce(&mut egui::Ui, egui::Rect, Color32),
) -> bool {
    let t = animate_bool(ui.ctx(), egui::Id::new(id_salt), active, 0.18);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::click());
    let bg = if active && is_page {
        lerp_color(SURFACE, ACCENT_TILE_BG, t)
    } else if active {
        RAISED
    } else if resp.hovered() {
        SURFACE_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_INNER), bg);
    if active || resp.hovered() {
        let stroke_col = if active && is_page {
            with_alpha(ACCENT, 0.55)
        } else if active {
            CARD_BORDER
        } else {
            HAIRLINE
        };
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(RADIUS_INNER),
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );
    }
    if is_page && t > 0.01 {
        let bar_h = 18.0 * t;
        ui.painter().rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(rect.left() - 6.0, rect.center().y),
                egui::vec2(3.0, bar_h),
            ),
            CornerRadius::same(2),
            with_alpha(ACCENT, t),
        );
    }
    let fg = if active && is_page {
        ACCENT
    } else if active || resp.hovered() {
        TEXT
    } else {
        MUTED
    };
    draw_glyph(ui, rect, fg);
    if let Some(dot_col) = dot {
        let pos = egui::pos2(rect.right() - 7.0, rect.top() + 7.0);
        ui.painter().circle_filled(pos, 4.5, TERMINAL_BG);
        ui.painter().circle_filled(pos, 3.0, dot_col);
    }
    resp.on_hover_text(tooltip).clicked()
}

fn draw_dock(ui: &mut egui::Ui, core: &Core, state: &mut UiState) {
    ui.vertical_centered(|ui| {
        if let Some(tex) = &state.app_icon {
            let (logo_rect, logo_resp) =
                ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
            egui::Image::new(tex)
                .fit_to_exact_size(egui::vec2(32.0, 32.0))
                .corner_radius(CornerRadius::same(8))
                .paint_at(ui, logo_rect.shrink(1.0));
            if logo_resp
                .on_hover_text(format!("{} v{}", crate::APP_NAME, env!("CARGO_PKG_VERSION")))
                .clicked()
            {
                state.page = Page::Tracker;
            }
        }
        ui.add_space(10.0);
        hairline(ui);
        ui.add_space(10.0);

        if dock_button(
            ui,
            "dock-tracker",
            "PortWatch Lab & Hardware Advisor",
            state.page == Page::Tracker,
            true,
            None,
            draw_tracker_glyph,
        ) {
            state.page = Page::Tracker;
        }
        ui.add_space(6.0);

        let active_build_name = core
            .active_build()
            .map(|b| format!("Build Deck ({})", b.name))
            .unwrap_or_else(|| "Build Deck".to_string());
        let deck_dot = if state.running { Some(SUCCESS) } else { None };
        if dock_button(
            ui,
            "dock-build",
            &active_build_name,
            state.page == Page::Build,
            true,
            deck_dot,
            draw_deck_glyph,
        ) {
            state.page = Page::Build;
        }
        ui.add_space(6.0);

        // AmericasM's game client is for Windows only.
        if cfg!(windows) {
            if dock_button(
                ui,
                "dock-servers",
                "Multiplayer Servers (AmericasM)",
                state.page == Page::Servers,
                true,
                None,
                draw_servers_glyph,
            ) {
                state.actions.push(Action::OpenServers);
            }
            ui.add_space(6.0);
        }

        let op_busy = state.installing_build.is_some()
            || state.downloading_build.is_some()
            || state.updating_build.is_some()
            || state.deleting_build.is_some()
            || state.self_updating
            || state.installing_mod.is_some();
        let console_dot = if op_busy {
            Some(ACCENT)
        } else if state.running {
            Some(SUCCESS)
        } else {
            None
        };
        if dock_button(
            ui,
            "dock-console",
            if state.log_open {
                "Hide console output"
            } else {
                "Show console output"
            },
            state.log_open,
            false,
            console_dot,
            draw_terminal_glyph,
        ) {
            state.log_open = !state.log_open;
        }
    });

    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        if dock_button(
            ui,
            "dock-settings",
            "Settings",
            state.page == Page::Settings,
            true,
            if state.self_update_installed.is_some() {
                Some(SUCCESS)
            } else {
                None
            },
            draw_sliders_glyph,
        ) {
            state.page = if state.page == Page::Settings {
                Page::Build
            } else {
                Page::Settings
            };
        }
        ui.add_space(6.0);
        if dock_button(
            ui,
            "dock-library-toggle",
            if state.sidebar_collapsed {
                "Show build library"
            } else {
                "Hide build library"
            },
            !state.sidebar_collapsed,
            false,
            None,
            draw_sidebar_glyph,
        ) {
            state.sidebar_collapsed = !state.sidebar_collapsed;
        }
        ui.add_space(6.0);
        if dock_button(
            ui,
            "dock-add",
            "Add installed build or suggest launcher",
            state.add_build.is_some(),
            false,
            None,
            draw_plus_glyph,
        ) {
            state.actions.push(Action::AddBuildStart);
        }
        ui.add_space(8.0);
        hairline(ui);
    });
}

fn draw_rail_build_row(
    ui: &mut egui::Ui,
    core: &Core,
    state: &mut UiState,
    build: &Build,
    current_id: &str,
) {
    ensure_custom_build_icon(ui.ctx(), state, build);
    let selected = build.id == current_id && state.page == Page::Build;
    let sel_t = animate_bool(
        ui.ctx(),
        egui::Id::new(("rail-sel", build.id.as_str())),
        selected,
        0.18,
    );
    let values = core.values(&build.id);
    let version = model::build_version(build, &values);
    let run_missing = model::build_missing(build, &values);
    let downloading = state.downloading_build.as_deref() == Some(build.id.as_str());
    let installing = state.installing_build.as_deref() == Some(build.id.as_str());
    let updating = state.updating_build.as_deref() == Some(build.id.as_str());
    let deleting = state.deleting_build.as_deref() == Some(build.id.as_str());
    let is_running_here = state.running && build.id == current_id;
    let busy = downloading || installing || updating || deleting;
    let dot_color = if is_running_here {
        SUCCESS
    } else if busy {
        ACCENT
    } else if run_missing {
        CARD_BORDER
    } else {
        SUCCESS
    };

    let bg = if selected {
        lerp_color(SURFACE, RAISED, sel_t)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, with_alpha(ACCENT, 0.45))
    } else {
        Stroke::NONE
    };
    let inner = egui::Frame::new()
        .fill(bg)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(RADIUS_INNER))
        .inner_margin(Margin::symmetric(8, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let border = lerp_color(HAIRLINE, with_alpha(ACCENT, 0.6), sel_t);
                draw_build_icon(ui, state, build, 30.0, sel_t, border);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    let name_col = if run_missing && !selected && !busy {
                        lerp_color(MUTED, TEXT, 0.65)
                    } else {
                        TEXT
                    };
                    ui.label(text_semibold(ui.ctx(), &build.name, 13.0).color(name_col));
                    let sub = if is_running_here {
                        "Running now".to_string()
                    } else if downloading {
                        "Downloading...".to_string()
                    } else if installing {
                        "Installing...".to_string()
                    } else if updating {
                        "Updating...".to_string()
                    } else if deleting {
                        "Deleting...".to_string()
                    } else if run_missing {
                        "Available".to_string()
                    } else if version.is_empty() {
                        "Ready".to_string()
                    } else {
                        version
                    };
                    let sub_col = if is_running_here {
                        SUCCESS
                    } else if busy {
                        ACCENT
                    } else {
                        MUTED
                    };
                    ui.label(RichText::new(sub).size(10.5).color(sub_col));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (dot, _) =
                        ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        3.0,
                        with_alpha(
                            dot_color,
                            if selected || busy || is_running_here {
                                1.0
                            } else {
                                0.78
                            },
                        ),
                    );
                });
            });
        });
    let response = inner.response.interact(egui::Sense::click());
    if sel_t > 0.01 {
        let r = response.rect;
        let height = (r.height() - 12.0) * sel_t;
        ui.painter().rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(r.left() + 1.5, r.center().y),
                egui::vec2(3.0, height),
            ),
            CornerRadius::same(2),
            with_alpha(ACCENT, sel_t),
        );
    }
    if response.hovered() && !selected {
        ui.painter().rect_filled(
            response.rect,
            CornerRadius::same(RADIUS_INNER),
            with_alpha(SURFACE_HOVER, 0.45),
        );
    }
    if response.clicked() {
        state.page = Page::Build;
        if build.id != current_id {
            state.actions.push(Action::SwitchBuild(build.id.clone()));
        }
    }
    ui.add_space(2.0);
}

fn draw_rail(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    let visible_builds: Vec<Build> = core
        .builds
        .iter()
        .filter(|b| {
            b.visible_on_current_os(&core.values(&b.id))
                && !core
                    .settings
                    .hide_legacy_builds
                    .iter()
                    .any(|id| id == &b.id)
        })
        .cloned()
        .collect();
    let mut installed = Vec::new();
    let mut available = Vec::new();
    for b in visible_builds {
        let vals = core.values(&b.id);
        if model::build_missing(&b, &vals) {
            available.push(b);
        } else {
            installed.push(b);
        }
    }

    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(text_bold(ui.ctx(), "Library", 15.5).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            badge(
                ui,
                &format!("{} ready", installed.len()),
                if installed.is_empty() { MUTED } else { SUCCESS },
                RAISED,
                HAIRLINE,
            );
        });
    });
    ui.add_space(10.0);
    hairline(ui);
    ui.add_space(10.0);

    let current = core.settings.current_build.clone();
    let list_max_height = (ui.available_height() - 54.0).max(56.0);
    egui::ScrollArea::vertical()
        .id_salt("rail-builds-scroll")
        .max_height(list_max_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !installed.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(text_semibold(ui.ctx(), "Installed", 11.0).color(MUTED));
                });
                ui.add_space(4.0);
                for build in &installed {
                    draw_rail_build_row(ui, core, state, build, &current);
                }
            }
            if !available.is_empty() {
                if !installed.is_empty() {
                    ui.add_space(10.0);
                }
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(text_semibold(ui.ctx(), "Available to install", 11.0).color(MUTED));
                });
                ui.add_space(4.0);
                for build in &available {
                    draw_rail_build_row(ui, core, state, build, &current);
                }
            }
        });

    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        if ui
            .add(
                egui::Button::new(RichText::new("+ Link or suggest build").size(12.0).color(MUTED))
                    .fill(RAISED)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .min_size(egui::vec2(ui.available_width(), 30.0)),
            )
            .clicked()
        {
            state.actions.push(Action::AddBuildStart);
        }
        ui.add_space(6.0);
        hairline(ui);
    });
}

fn draw_play_cta(ui: &mut egui::Ui, enabled: bool) -> bool {
    let desired = egui::vec2(138.0, 44.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let fill = if !enabled {
        with_alpha(ACCENT, 0.35)
    } else if resp.is_pointer_button_down_on() {
        lerp_color(ACCENT, Color32::BLACK, 0.14)
    } else if resp.hovered() {
        lerp_color(ACCENT, Color32::WHITE, 0.12)
    } else {
        ACCENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_INNER), fill);
    if enabled && resp.hovered() {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(RADIUS_INNER + 1),
            Stroke::new(1.0_f32, with_alpha(ACCENT, 0.45)),
            egui::StrokeKind::Outside,
        );
    }
    let ink = if enabled {
        ACCENT_INK
    } else {
        with_alpha(ACCENT_INK, 0.6)
    };
    let tri_center = egui::pos2(rect.center().x - 22.0, rect.center().y);
    draw_play_triangle(ui.painter(), tri_center, 11.5, ink);
    ui.painter().text(
        egui::pos2(rect.center().x + 8.0, rect.center().y),
        Align2::CENTER_CENTER,
        "Play",
        font_bold(ui.ctx(), 15.5),
        ink,
    );
    enabled && resp.clicked()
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
    let installing = state.installing_build.as_deref() == Some(build.id.as_str());
    let updating = state.updating_build.as_deref() == Some(build.id.as_str());

    ensure_custom_build_icon(ui.ctx(), state, &build);
    let values = core.values(&build.id);
    let pw_id = model::portwatch_id(&build, &values);
    let pw_stats = state
        .portwatch
        .as_ref()
        .and_then(|s| s.build_stats(&pw_id))
        .cloned();
    let lab_score_hero = pw_stats
        .as_ref()
        .map(|s| s.lab_score())
        .filter(|score| *score > 0.0);
    let installed_mod_count = state.installed.for_build(&build.id).len();

    // Stage Hero Card with atmospheric blurred banner backdrop + bottom telemetry strip.
    let stage = egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let hero_bg_rect = egui::Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(ui.available_width(), 110.0),
            );
            if let Some(banner) = state.hero_banner.as_ref().or(state.night_banner.as_ref()) {
                paint_banner_backdrop(
                    ui.painter(),
                    hero_bg_rect.shrink(1.0),
                    banner,
                    SURFACE,
                    CornerRadius {
                        nw: RADIUS_CARD,
                        ne: RADIUS_CARD,
                        sw: 0,
                        se: 0,
                    },
                    0.88,
                    0.42,
                );
            }
            egui::Frame::new()
                .inner_margin(Margin::symmetric(20, 18))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        draw_build_icon(ui, state, &build, 62.0, 1.0, with_alpha(ACCENT, 0.55));
                        ui.add_space(16.0);
                        ui.vertical(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(text_bold(ui.ctx(), &build.name, 27.0).color(TEXT));
                                if state.running {
                                    tinted_badge(ui, "Running", SUCCESS);
                                } else if updating {
                                    tinted_badge(ui, "Updating", ACCENT);
                                }
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if let Some(m) = &meta {
                                    if !m.run_missing && !m.version.is_empty() {
                                        badge(ui, &m.version, TEXT, RAISED, CARD_BORDER);
                                    } else if m.run_missing {
                                        tinted_badge(ui, "Not installed", AMBER);
                                    }
                                    if m.native {
                                        tinted_badge(ui, "Native Linux", SUCCESS);
                                    } else if cfg!(windows) {
                                        tinted_badge(ui, "Native Windows", BLUE);
                                    } else if build.linux_proton {
                                        badge(ui, "Direct Proton", MUTED, RAISED, HAIRLINE);
                                    } else {
                                        badge(ui, "Wine / Proton", MUTED, RAISED, HAIRLINE);
                                    }
                                }
                                if let Some(score) = lab_score_hero {
                                    accent_badge(ui, &format!("Lab {}", format_score(score)));
                                }
                                if let Some(stats) = &pw_stats {
                                    if let Some(lab) = &stats.lab {
                                        milestone_badge(ui, &milestone_label(&lab.reached));
                                    }
                                }
                            });
                            if let Some(m) = &meta {
                                ui.add_space(5.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    ui.label(
                                        RichText::new(truncate(&m.path, 68))
                                            .monospace()
                                            .size(11.0)
                                            .color(MUTED),
                                    )
                                    .on_hover_text(&m.path);
                                    if !m.run_missing
                                        && ui
                                            .add(
                                                egui::Button::new(
                                                    text_semibold(ui.ctx(), "Open folder", 11.5)
                                                        .color(ACCENT),
                                                )
                                                .frame(false),
                                            )
                                            .clicked()
                                    {
                                        state.actions.push(Action::OpenBuild);
                                    }
                                });
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if state.running {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            text_bold(ui.ctx(), "Stop", 14.5).color(DANGER),
                                        )
                                        .fill(with_alpha(DANGER, 0.14))
                                        .stroke(Stroke::new(1.0_f32, with_alpha(DANGER, 0.55)))
                                        .corner_radius(CornerRadius::same(RADIUS_INNER))
                                        .min_size(egui::vec2(114.0, 44.0)),
                                    )
                                    .clicked()
                                {
                                    state.actions.push(Action::Stop);
                                }
                            } else if run_missing && can_download {
                                let label = if downloading {
                                    "Downloading..."
                                } else {
                                    "Download build"
                                };
                                if ui
                                    .add_enabled(
                                        !downloading,
                                        egui::Button::new(
                                            text_bold(ui.ctx(), label, 14.5).color(ACCENT_INK),
                                        )
                                        .fill(ACCENT)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(RADIUS_INNER))
                                        .min_size(egui::vec2(146.0, 44.0)),
                                    )
                                    .clicked()
                                {
                                    state.actions.push(Action::DownloadBuild {
                                        build_id: build.id.clone(),
                                    });
                                }
                            } else if run_missing && can_install {
                                let label = if installing {
                                    "Installing..."
                                } else {
                                    "Install runtime"
                                };
                                if ui
                                    .add_enabled(
                                        !installing,
                                        egui::Button::new(
                                            text_bold(ui.ctx(), label, 14.5).color(ACCENT_INK),
                                        )
                                        .fill(ACCENT)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(RADIUS_INNER))
                                        .min_size(egui::vec2(146.0, 44.0)),
                                    )
                                    .clicked()
                                {
                                    state.install_prompt = Some(build.id.clone());
                                }
                            } else {
                                let op_busy = state.downloading_build.is_some()
                                    || state.installing_build.is_some()
                                    || state.updating_build.is_some()
                                    || state.deleting_build.is_some();
                                if draw_play_cta(ui, !op_busy) {
                                    state.actions.push(Action::Launch);
                                }
                                ui.add_space(12.0);
                                if ui
                                    .add_enabled(
                                        !op_busy,
                                        egui::Button::new(
                                            text_semibold(ui.ctx(), "Dry run", 13.0).color(TEXT),
                                        )
                                        .fill(RAISED)
                                        .stroke(Stroke::new(1.0_f32, HAIRLINE))
                                        .corner_radius(CornerRadius::same(RADIUS_INNER))
                                        .min_size(egui::vec2(92.0, 44.0)),
                                    )
                                    .clicked()
                                {
                                    state.actions.push(Action::DryRun);
                                }
                            }
                        });
                    });

                    if let Some(m) = &meta {
                        if m.run_missing {
                            ui.add_space(10.0);
                            let expected_entry = if cfg!(windows) {
                                if build.exe_hint.trim().is_empty() {
                                    "larp.exe".to_string()
                                } else {
                                    build.exe_hint.trim().replace('/', "\\")
                                }
                            } else {
                                "run.sh".to_string()
                            };
                            let message = if m.native {
                                if can_install {
                                    "Runtime not installed yet. Click Install runtime to set it up automatically.".to_string()
                                } else {
                                    "The runtime command is missing. Install it or fix the command in builds.json.".to_string()
                                }
                            } else if can_download {
                                format!(
                                    "Not installed yet. Click Download build to fetch the latest release, or link an existing folder with {expected_entry}."
                                )
                            } else {
                                format!("{expected_entry} is missing. Check the folder path or reinstall this build.")
                            };
                            ui.label(RichText::new(message).size(12.0).color(AMBER));
                        }
                    }
                });

            hairline(ui);
            draw_portwatch_strip(ui, state, &pw_id, pw_stats.as_ref());
        });

    // Subtle top-right architectural accent tick on the stage card.
    let sr = stage.response.rect;
    ui.painter().line_segment(
        [
            egui::pos2(sr.left() + 18.0, sr.top()),
            egui::pos2(sr.left() + 92.0, sr.top()),
        ],
        Stroke::new(2.0_f32, with_alpha(ACCENT, 0.85)),
    );

    ui.add_space(16.0);

    // Segmented pill switcher bar for Build Deck views.
    let mods_tab_label = if installed_mod_count > 0 {
        format!("Mods ({installed_mod_count})")
    } else {
        "Mods".to_string()
    };
    ui.horizontal(|ui| {
        egui::Frame::new()
            .fill(TERMINAL_BG)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_INNER))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (tab, label) in [
                        (Tab::Play, "Overview".to_string()),
                        (Tab::Options, "Options".to_string()),
                        (Tab::Mods, mods_tab_label.clone()),
                        (Tab::Saves, "Saves".to_string()),
                    ] {
                        let selected = state.tab == tab;
                        let fill = if selected {
                            RAISED
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if selected {
                            Stroke::new(1.0_f32, CARD_BORDER)
                        } else {
                            Stroke::NONE
                        };
                        let fg = if selected { TEXT } else { MUTED };
                        let btn = egui::Button::new(text_semibold(ui.ctx(), &label, 12.5).color(fg))
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                            .min_size(egui::vec2(92.0, 30.0));
                        if ui.add(btn).clicked() {
                            state.tab = tab;
                        }
                    }
                });
            });
    });

    ui.add_space(14.0);

    let content_height = ui.available_height().max(160.0);
    egui::ScrollArea::vertical()
        .id_salt("tab-scroll")
        .max_height(content_height)
        .auto_shrink([false, false])
        .show(ui, |ui| match state.tab {
            Tab::Play => draw_overview(ui, core, state, &build),
            Tab::Options => draw_options(ui, core, state, &build),
            Tab::Mods => draw_mods(ui, core, state, &build),
            Tab::Saves => draw_saves(ui, core, state),
        });
}

fn draw_tracker_page(ui: &mut egui::Ui, core: &Core, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(text_bold(ui.ctx(), "PortWatch Lab", 27.0).color(TEXT));
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Live community compatibility rankings, FPS telemetry, and hardware advisor.",
                )
                .size(12.5)
                .color(MUTED),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(
                        text_semibold(ui.ctx(), "portwatch-vi.xyz", 12.0).color(ACCENT),
                    )
                    .fill(with_alpha(ACCENT, 0.12))
                    .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT, 0.38)))
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .min_size(egui::vec2(0.0, 30.0)),
                )
                .clicked()
            {
                state
                    .actions
                    .push(Action::OpenUrl(portwatch::SITE_URL.to_string()));
            }
            ui.add_space(10.0);
            if ui
                .add_enabled(
                    !state.portwatch_loading,
                    egui::Button::new(
                        text_semibold(
                            ui.ctx(),
                            if state.portwatch_loading {
                                "Refreshing..."
                            } else {
                                "Refresh"
                            },
                            12.0,
                        )
                        .color(TEXT),
                    )
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .min_size(egui::vec2(84.0, 30.0)),
                )
                .clicked()
            {
                state.actions.push(Action::PortwatchRefresh);
            }
        });
    });
    ui.add_space(14.0);
    egui::ScrollArea::vertical()
        .id_salt("tracker-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 8,
                })
                .show(ui, |ui| draw_tracker(ui, core, state));
        });
}

fn hairline(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, HAIRLINE);
}

fn group_title(ui: &mut egui::Ui, title: &str) {
    ui.label(text_semibold(ui.ctx(), title, 13.0).color(TEXT));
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

fn draw_portwatch_strip(
    ui: &mut egui::Ui,
    state: &mut UiState,
    pw_id: &str,
    build_stats: Option<&portwatch::BuildStats>,
) {
    let loading = state.portwatch_loading;
    let cached_only = state.portwatch_error.is_some();
    let (exe_line, news_line, alerts, updated) = match state.portwatch.as_ref() {
        Some(snapshot) => {
            let news_line = snapshot.latest_news().map(|news| {
                format!(
                    "{}  {}",
                    portwatch::short_date(&news.date),
                    truncate(&news.title, 110)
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
        .fill(with_alpha(TERMINAL_BG, 0.55))
        .corner_radius(CornerRadius {
            nw: 0,
            ne: 0,
            sw: RADIUS_CARD,
            se: RADIUS_CARD,
        })
        .inner_margin(Margin::symmetric(20, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let dot_color = if !alerts.is_empty() {
                    AMBER
                } else if state.portwatch.is_some() {
                    ACCENT
                } else {
                    MUTED
                };
                let (dot, _) = ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, dot_color);
                ui.label(text_semibold(ui.ctx(), "PortWatch", 11.5).color(MUTED));

                if let Some(stats) = build_stats {
                    let mut items: Vec<(String, &'static str)> = Vec::new();
                    if stats.gta.fps > 0.0 {
                        items.push((format_fps(stats.gta.fps), " fps avg"));
                    } else if let Some(r) = &stats.fps_range {
                        if r.len() == 2 {
                            items.push((format!("{:.0}-{:.0}", r[0], r[1]), " fps"));
                        }
                    }
                    if stats.gta.render > 0.0 {
                        items.push((format!("{:.0}%", stats.gta.render * 100.0), " fidelity"));
                    }
                    let testers = stats.display_testers();
                    if testers > 0 {
                        items.push((testers.to_string(), " testers"));
                    }
                    if let Some(cph) = stats.crashes_per_hour {
                        items.push((format!("{cph:.2}/h"), " crashes"));
                    }
                    if !items.is_empty() {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(RichText::new("  ·  ").size(11.5).color(CARD_BORDER));
                        for (idx, (val, unit)) in items.iter().enumerate() {
                            if idx > 0 {
                                ui.label(RichText::new("  ·  ").size(11.5).color(CARD_BORDER));
                            }
                            ui.label(text_semibold(ui.ctx(), val, 12.0).color(TEXT));
                            ui.label(RichText::new(*unit).size(11.5).color(MUTED));
                        }
                    } else if !exe_line.is_empty() {
                        ui.label(RichText::new(&exe_line).size(12.0).color(TEXT));
                    }
                } else if state.portwatch.is_some() {
                    ui.label(RichText::new(&exe_line).size(12.0).color(TEXT));
                    if !updated.is_empty() {
                        ui.label(
                            RichText::new(format!("updated {updated}"))
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                } else if loading {
                    ui.label(
                        RichText::new("Syncing live compatibility telemetry...")
                            .size(12.0)
                            .color(MUTED),
                    );
                } else if let Some(err) = &error {
                    ui.label(
                        RichText::new(format!("Offline: {}", truncate(err, 80)))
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
                    ui.add_space(18.0);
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
                        ui.add_space(14.0);
                        ui.label(RichText::new("cached").size(11.0).color(MUTED));
                    }
                });
            });
            if let Some(line) = &news_line {
                ui.add_space(3.0);
                ui.label(RichText::new(line).size(11.5).color(MUTED));
            }
            for alert in &alerts {
                ui.add_space(3.0);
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
    let os_filter_label = if cfg!(windows) { "Windows" } else { "Linux" };
    let night_banner_ref = state.night_banner.clone();
    let visible_for_rec: Vec<Build> = core
        .builds
        .iter()
        .filter(|b| b.visible_on_current_os(&core.values(&b.id)))
        .cloned()
        .collect();
    let rec_pair = state.system_profile.clone().and_then(|profile| {
        crate::sysinfo::recommend_build_with_portwatch(
            &profile,
            &visible_for_rec,
            state.portwatch.as_ref(),
        )
        .map(|rec| (profile, rec))
    });

    let snapshot = state.portwatch.clone();
    let ranked_summary = snapshot.as_ref().and_then(|snap| {
        let ranked = ranked_builds(snap);
        ranked.first().map(|(_, leader)| {
            let total_testers: u64 = ranked.iter().map(|(_, s)| s.display_testers()).sum();
            ((*leader).clone(), total_testers, ranked.len())
        })
    });

    // Top Bento Split: Overall Progress side-by-side with Hardware Advisor on wide screens.
    match (&ranked_summary, &rec_pair) {
        (Some((leader, total_testers, ranked_len)), Some((profile, rec))) => {
            let avail = ui.available_width();
            if avail >= 720.0 {
                let gap = 14.0;
                let left_w = ((avail - gap) * 0.52).floor();
                let right_w = (avail - gap - left_w).max(240.0);
                two_columns(
                    ui,
                    state,
                    left_w,
                    gap,
                    right_w,
                    |ui, _| {
                        draw_overall_progress(
                            ui,
                            leader,
                            *total_testers,
                            *ranked_len,
                            night_banner_ref.as_ref(),
                        )
                    },
                    |ui, state| draw_recommendation_card(ui, profile, rec, state),
                );
            } else {
                draw_overall_progress(
                    ui,
                    leader,
                    *total_testers,
                    *ranked_len,
                    night_banner_ref.as_ref(),
                );
                ui.add_space(12.0);
                draw_recommendation_card(ui, profile, rec, state);
            }
            ui.add_space(16.0);
        }
        (Some((leader, total_testers, ranked_len)), None) => {
            draw_overall_progress(
                ui,
                leader,
                *total_testers,
                *ranked_len,
                night_banner_ref.as_ref(),
            );
            ui.add_space(16.0);
        }
        (None, Some((profile, rec))) => {
            draw_recommendation_card(ui, profile, rec, state);
            ui.add_space(16.0);
        }
        (None, None) => {}
    }

    let Some(snapshot) = snapshot else {
        if state.portwatch_loading {
            ui.label(
                RichText::new("Loading PortWatch Lab rankings...")
                    .size(12.5)
                    .color(MUTED),
            );
        } else if let Some(err) = &state.portwatch_error {
            ui.label(
                RichText::new(format!("PortWatch unavailable: {err}"))
                    .size(12.5)
                    .color(AMBER),
            );
        } else {
            ui.label(
                RichText::new("No PortWatch data yet.")
                    .size(12.5)
                    .color(MUTED),
            );
        }
        return;
    };

    let ranked = ranked_builds(&snapshot);
    if ranked.is_empty() && state.portwatch_loading {
        ui.label(
            RichText::new("Refreshing PortWatch Lab rankings...")
                .size(12.5)
                .color(MUTED),
        );
        return;
    }

    // Build lookup from PortWatch id -> Lucid build metadata so rows match declared OS & jump straight in.
    let mut pw_to_lucid: BTreeMap<String, (String, bool, bool)> = BTreeMap::new();
    for b in core
        .builds
        .iter()
        .filter(|b| b.visible_on_current_os(&core.values(&b.id)))
    {
        let pid = model::portwatch_id(b, &core.values(&b.id));
        if !pid.is_empty() {
            let only_linux = b.platforms.len() == 1 && b.platforms[0].eq_ignore_ascii_case("linux");
            pw_to_lucid
                .entry(pid)
                .or_insert_with(|| (b.id.clone(), only_linux, b.linux_proton));
        }
    }

    let query = state.tracker_query.trim().to_lowercase();
    let visible: Vec<(usize, &String, &portwatch::BuildStats)> = ranked
        .iter()
        .enumerate()
        .filter(|(_, (id, stats))| {
            let lucid_info = pw_to_lucid.get(id.as_str());
            if state.tracker_mine_only && lucid_info.is_none() {
                return false;
            }
            if state.tracker_linux_only {
                let effective_os = if let Some((_, only_linux, _)) = lucid_info {
                    if *only_linux {
                        os_filter_label.eq_ignore_ascii_case("Linux")
                    } else {
                        stats.has_os(os_filter_label)
                    }
                } else {
                    stats.has_os(os_filter_label)
                };
                if !effective_os {
                    return false;
                }
            }
            if query.is_empty() {
                return true;
            }
            let effort_summary = snapshot
                .effort(id.as_str())
                .map(|e| e.summary.as_str())
                .unwrap_or("");
            let haystack = format!(
                "{} {} {} {}",
                stats.name,
                id,
                stats.repo.as_deref().unwrap_or(""),
                effort_summary
            )
            .to_lowercase();
            query
                .split_whitespace()
                .all(|token| haystack.contains(token))
        })
        .map(|(rank, (id, stats))| (rank, *id, *stats))
        .collect();

    // Filter toolbar directly above the leaderboard.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_sized(
            [220.0, 30.0],
            TextEdit::singleline(&mut state.tracker_query).hint_text("Filter ranked builds"),
        );
        filter_pill(ui, "In launcher", &mut state.tracker_mine_only);
        filter_pill(ui, os_filter_label, &mut state.tracker_linux_only);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!(
                    "{} of {} ranked  ·  updated {}",
                    visible.len(),
                    ranked.len(),
                    portwatch::short_date(&snapshot.community.updated)
                ))
                .size(11.5)
                .color(MUTED),
            );
        });
    });
    ui.add_space(10.0);

    if visible.is_empty() {
        egui::Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_CARD))
            .inner_margin(Margin::symmetric(18, 16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("No ranked builds match the active search or filters.")
                        .size(12.5)
                        .color(MUTED),
                );
            });
        return;
    }

    let mut switch_target: Option<String> = None;
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let total_rows = visible.len();
            for (idx, (rank, id, stats)) in visible.into_iter().enumerate() {
                let effort = snapshot.effort(id.as_str());
                let lucid_info = pw_to_lucid
                    .get(id.as_str())
                    .map(|(bid, only_linux, _)| (bid.as_str(), *only_linux));
                let row_icon = lucid_info
                    .and_then(|(bid, _)| state.build_icons.get(bid).cloned())
                    .or_else(|| {
                        stats
                            .icon_url
                            .as_deref()
                            .and_then(|url| state.media.get(ui.ctx(), url, 96))
                    });
                if let Some(chosen) = draw_race_card(
                    ui,
                    id,
                    stats,
                    effort,
                    rank,
                    lucid_info,
                    row_icon.as_ref(),
                    &mut state.actions,
                ) {
                    switch_target = Some(chosen);
                }
                if idx + 1 < total_rows {
                    hairline(ui);
                }
            }
        });
    if let Some(build_id) = switch_target {
        state.page = Page::Build;
        state.tab = Tab::Play;
        state.actions.push(Action::SwitchBuild(build_id));
    }
}

fn draw_servers_page(ui: &mut egui::Ui, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(text_bold(ui.ctx(), "Servers", 27.0).color(TEXT));
            ui.add_space(2.0);
            ui.label(
                RichText::new("Public multiplayer servers of AmericasM.")
                    .size(12.5)
                    .color(MUTED),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(
                        text_semibold(ui.ctx(), "americasm.tech", 12.0).color(ACCENT),
                    )
                    .fill(with_alpha(ACCENT, 0.12))
                    .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT, 0.38)))
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .min_size(egui::vec2(0.0, 30.0)),
                )
                .clicked()
            {
                state
                    .actions
                    .push(Action::OpenUrl(servers::SITE_URL.to_string()));
            }
            ui.add_space(10.0);
            let label = if state.servers.loading {
                "Refreshing..."
            } else {
                "Refresh"
            };
            if ui
                .add_enabled(
                    !state.servers.loading,
                    egui::Button::new(text_semibold(ui.ctx(), label, 12.0).color(TEXT))
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0_f32, HAIRLINE))
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .min_size(egui::vec2(84.0, 30.0)),
                )
                .clicked()
            {
                state.actions.push(Action::ServersRefresh);
            }
        });
    });
    ui.add_space(14.0);
    egui::ScrollArea::vertical()
        .id_salt("servers-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 8,
                })
                .show(ui, |ui| draw_servers(ui, state));
        });
}

fn servers_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

fn draw_servers(ui: &mut egui::Ui, state: &mut UiState) {
    let installed = state.servers.installed;
    let joinable = installed == Some(true) && !state.running;
    if installed == Some(true) {
        ui.label(
            RichText::new(
                "Join opens AmericasM, which starts the game and connects by itself. \
                 It uses its own runner and settings, not the build selected in Lucid.",
            )
            .size(12.0)
            .color(MUTED),
        );
    } else if installed == Some(false) {
        servers_card(ui, |ui| {
            ui.label(text_semibold(ui.ctx(), "AmericasM is not installed", 13.0).color(TEXT));
            ui.label(
                RichText::new(
                    "Joining needs AmericasM, a separate program with its own runner and settings. \
                     Install it from its website, then press Refresh.",
                )
                .size(12.0)
                .color(MUTED),
            );
            ui.add_space(4.0);
            if ui
                .add(
                    egui::Button::new(
                        text_semibold(ui.ctx(), "Get AmericasM", 12.0).color(ACCENT_INK),
                    )
                    .fill(ACCENT)
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .min_size(egui::vec2(0.0, 30.0)),
                )
                .clicked()
            {
                state
                    .actions
                    .push(Action::OpenUrl(servers::SITE_URL.to_string()));
            }
        });
    }
    ui.add_space(12.0);

    if let Some(err) = state.servers.error {
        ui.label(RichText::new(err.text()).size(12.5).color(AMBER));
        ui.add_space(8.0);
    }
    let ServersView {
        list: Some(list),
        query,
        ..
    } = &mut state.servers
    else {
        if state.servers.loading {
            ui.label(
                RichText::new("Loading servers from americasm.tech...")
                    .size(12.5)
                    .color(MUTED),
            );
        }
        return;
    };
    let visible: Vec<&servers::Server> = list.iter().filter(|s| s.matches(query)).collect();

    ui.horizontal(|ui| {
        ui.add_sized(
            [220.0, 30.0],
            TextEdit::singleline(query).hint_text("Search servers"),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let players: u32 = list.iter().map(|s| s.players).sum();
            ui.label(
                RichText::new(format!(
                    "{} of {} servers  ·  {players} playing",
                    visible.len(),
                    list.len()
                ))
                .size(11.5)
                .color(MUTED),
            );
        });
    });
    ui.add_space(10.0);

    if visible.is_empty() {
        let text = if list.is_empty() {
            "No public servers are online right now."
        } else {
            "No servers match the search."
        };
        servers_card(ui, |ui| {
            ui.label(RichText::new(text).size(12.5).color(MUTED));
        });
        return;
    }

    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            for (idx, server) in visible.iter().enumerate() {
                if idx > 0 {
                    hairline(ui);
                }
                draw_server_row(ui, server, joinable, &mut state.actions);
            }
        });
}

fn draw_server_row(
    ui: &mut egui::Ui,
    server: &servers::Server,
    joinable: bool,
    actions: &mut Vec<Action>,
) {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            let gap = 14.0;
            let right_w = 150.0;
            let left_w = (ui.available_width() - gap - right_w).max(120.0);
            two_columns(
                ui,
                actions,
                left_w,
                gap,
                right_w,
                |ui, _| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(text_bold(ui.ctx(), &server.name, 15.0).color(TEXT));
                        if server.whitelisted {
                            tinted_badge(ui, "Whitelist", AMBER);
                        }
                        if server.is_full() {
                            tinted_badge(ui, "Full", DANGER);
                        }
                    });
                    if !server.description.is_empty() {
                        ui.label(RichText::new(&server.description).size(12.0).color(MUTED));
                    }
                    if !server.tags.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                            for tag in &server.tags {
                                badge(ui, tag, MUTED, RAISED, HAIRLINE);
                            }
                        });
                    }
                },
                |ui, actions| {
                    let size = egui::vec2(right_w, 28.0);
                    let layout = egui::Layout::right_to_left(egui::Align::Center);
                    ui.allocate_ui_with_layout(size, layout, |ui| {
                        let join = egui::Button::new(
                            text_semibold(ui.ctx(), "Join", 11.5).color(TEXT),
                        )
                        .fill(RAISED)
                        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .min_size(egui::vec2(54.0, 28.0));
                        if ui
                            .add_enabled(joinable, join)
                            .on_disabled_hover_text(
                                "Needs AmericasM installed and no game running",
                            )
                            .clicked()
                        {
                            actions.push(Action::JoinServer(server.id.clone()));
                        }
                        let places = if server.max_players > 0 {
                            format!("{}/{}", server.players, server.max_players)
                        } else {
                            server.players.to_string()
                        };
                        let color = if server.players > 0 { SUCCESS } else { MUTED };
                        ui.label(text_semibold(ui.ctx(), places, 12.5).color(color));
                        let (icon, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 18.0), egui::Sense::hover());
                        draw_mini_people_glyph(ui.painter(), icon.center(), color);
                    });
                },
            );
        });
}

fn format_score(score: f64) -> String {
    if (score - score.round()).abs() < 0.05 {
        format!("{:.0}%", score.round())
    } else {
        format!("{score:.1}%")
    }
}

fn milestone_label(reached: &str) -> String {
    let mut chars = reached.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Tracked".to_string(),
    }
}

fn format_fps(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.05 {
        format!("{:.0}", fps.round())
    } else {
        format!("{fps:.1}")
    }
}

fn draw_recommendation_card(
    ui: &mut egui::Ui,
    profile: &crate::sysinfo::SystemProfile,
    rec: &crate::sysinfo::BuildRecommendation,
    state: &mut UiState,
) {
    let card = egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT, 0.45)))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 15))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(152.0);
            let max_summary_chars = ((ui.available_width() - 115.0) / 6.4).max(18.0) as usize;
            ui.horizontal(|ui| {
                accent_badge(ui, &rec.source_label);
                ui.label(
                    RichText::new(truncate(&profile.summary_line(), max_summary_chars))
                        .size(11.0)
                        .color(MUTED),
                )
                .on_hover_text(profile.summary_line());
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(text_bold(ui.ctx(), &rec.build_name, 22.0).color(TEXT));
                if let Some(alt) = &rec.runner_up {
                    badge(ui, &format!("Alt: {alt}"), MUTED, RAISED, HAIRLINE);
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(&rec.reason).size(12.0).color(MUTED));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if ui
                    .add(
                        egui::Button::new(
                            text_bold(ui.ctx(), format!("Open {}", rec.build_name), 13.0)
                                .color(ACCENT_INK),
                        )
                        .fill(ACCENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .min_size(egui::vec2(0.0, 32.0)),
                    )
                    .clicked()
                {
                    state.page = Page::Build;
                    state.tab = Tab::Play;
                    state.actions.push(Action::SwitchBuild(rec.build_id.clone()));
                }
                if let Some(url) = &rec.fps_url {
                    if ui
                        .add(
                            egui::Button::new(
                                text_semibold(ui.ctx(), "FPS estimator", 12.0).color(TEXT),
                            )
                            .fill(RAISED)
                            .stroke(Stroke::new(1.0_f32, HAIRLINE))
                            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                            .min_size(egui::vec2(0.0, 32.0)),
                        )
                        .clicked()
                    {
                        state.actions.push(Action::OpenUrl(url.clone()));
                    }
                }
            });
        });
    let r = card.response.rect;
    ui.painter().line_segment(
        [
            egui::pos2(r.left() + 16.0, r.top()),
            egui::pos2(r.left() + 84.0, r.top()),
        ],
        Stroke::new(2.0_f32, ACCENT),
    );
}

fn draw_stat_tile(ui: &mut egui::Ui, label: &str, value: &str, width: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let radius = CornerRadius::same(RADIUS_INNER);
    ui.painter().rect_filled(rect, radius, RAISED);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, HAIRLINE),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 12.0, rect.top() + 9.0),
        Align2::LEFT_TOP,
        value,
        font_bold(ui.ctx(), 16.5),
        TEXT,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 12.0, rect.bottom() - 8.0),
        Align2::LEFT_BOTTOM,
        label,
        FontId::proportional(10.5),
        MUTED,
    );
}

fn draw_overall_progress(
    ui: &mut egui::Ui,
    leader: &portwatch::BuildStats,
    total_testers: u64,
    ranked_count: usize,
    backdrop: Option<&TextureHandle>,
) {
    let score = leader.lab_score();
    let reached = leader
        .lab
        .as_ref()
        .map(|l| milestone_label(&l.reached))
        .unwrap_or_else(|| "Playable".to_string());
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 15))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(152.0);
            if let Some(tex) = backdrop {
                let bg_rect = egui::Rect::from_min_size(
                    ui.cursor().min - egui::vec2(18.0, 15.0),
                    egui::vec2(ui.available_width() + 36.0, 182.0),
                )
                .shrink(1.0);
                paint_banner_backdrop(
                    ui.painter(),
                    bg_rect,
                    tex,
                    SURFACE,
                    CornerRadius::same(RADIUS_CARD),
                    0.92,
                    0.62,
                );
            }
            ui.horizontal(|ui| {
                ui.label(text_semibold(ui.ctx(), "Overall progress", 12.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    milestone_badge(ui, &reached);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("Leader: {}", leader.name))
                            .size(12.0)
                            .color(TEXT),
                    );
                });
            });
            ui.add_space(10.0);
            let row_w = ui.available_width();
            let tile_h: f32 = 50.0;
            let tile_w: f32 = 78.0;
            let tile_gap: f32 = 8.0;
            let tiles_total_w = tile_w * 2.0 + tile_gap;
            let score_galley = ui.painter().layout_no_wrap(
                format_score(score),
                font_bold(ui.ctx(), 38.0),
                ACCENT,
            );
            let (score_rect, _) = ui.allocate_exact_size(
                egui::vec2(row_w, tile_h.max(score_galley.size().y)),
                egui::Sense::hover(),
            );
            let score_pos = egui::pos2(
                score_rect.left(),
                score_rect.center().y - score_galley.size().y * 0.5,
            );
            ui.painter().galley(score_pos, score_galley, ACCENT);
            if row_w >= 140.0 + tiles_total_w {
                let tiles_left = score_rect.right() - tiles_total_w;
                let tiles_rect = egui::Rect::from_min_size(
                    egui::pos2(tiles_left, score_rect.center().y - tile_h * 0.5),
                    egui::vec2(tiles_total_w, tile_h),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(tiles_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = tile_gap;
                        draw_stat_tile(ui, "Testers", &total_testers.to_string(), tile_w, tile_h);
                        draw_stat_tile(ui, "Ranked", &ranked_count.to_string(), tile_w, tile_h);
                    },
                );
            }
            ui.add_space(14.0);
            progress_bar_full(ui, (score / 100.0) as f32, 10.0, ACCENT);
            ui.add_space(7.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("6% Exe · 12% Frame · 18% Menu · 24% World · 30% Playable")
                        .size(10.5)
                        .color(MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new("100%").size(10.5).color(MUTED));
                });
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_race_card(
    ui: &mut egui::Ui,
    id: &str,
    stats: &portwatch::BuildStats,
    effort: Option<&portwatch::Effort>,
    rank: usize,
    lucid_info: Option<(&str, bool)>,
    icon_tex: Option<&TextureHandle>,
    actions: &mut Vec<Action>,
) -> Option<String> {
    let mut selected_lucid: Option<String> = None;
    let lucid_build_id = lucid_info.map(|(bid, _)| bid);
    let linux_only = lucid_info.map(|(_, only_linux)| only_linux).unwrap_or(false);
    let is_mine = lucid_build_id.is_some();
    let repo_url = stats
        .repo_url()
        .or_else(|| effort.and_then(|e| e.repo_url()));
    let score = stats.lab_score();
    let reached = stats
        .lab
        .as_ref()
        .map(|l| milestone_label(&l.reached))
        .unwrap_or_else(|| "Tracked".to_string());
    let name = if stats.name.is_empty() {
        id
    } else {
        stats.name.as_str()
    };
    let rank_color = match rank {
        0 => ACCENT,
        1 => AMBER,
        2 => TEXT,
        _ => MUTED,
    };

    let row = egui::Frame::new()
        .fill(if is_mine {
            with_alpha(RAISED, 0.55)
        } else {
            Color32::TRANSPARENT
        })
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rank_rect, _) =
                    ui.allocate_exact_size(egui::vec2(32.0, 28.0), egui::Sense::hover());
                ui.painter().rect_filled(
                    rank_rect,
                    CornerRadius::same(RADIUS_CONTROL),
                    if rank == 0 {
                        with_alpha(ACCENT, 0.16)
                    } else {
                        RAISED
                    },
                );
                ui.painter().text(
                    rank_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:02}", rank + 1),
                    font_bold(ui.ctx(), 12.0),
                    rank_color,
                );
                ui.add_space(10.0);
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
                let icon_rad = CornerRadius::same(RADIUS_INNER);
                if let Some(tex) = icon_tex {
                    ui.painter().rect_filled(icon_rect, icon_rad, SURFACE);
                    egui::Image::new(tex)
                        .fit_to_exact_size(egui::vec2(34.0, 34.0))
                        .corner_radius(icon_rad)
                        .paint_at(ui, icon_rect);
                } else {
                    let letter = name
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string();
                    ui.painter().rect_filled(
                        icon_rect,
                        icon_rad,
                        if is_mine { ACCENT_TILE_BG } else { RAISED },
                    );
                    ui.painter().text(
                        icon_rect.center(),
                        Align2::CENTER_CENTER,
                        letter,
                        font_bold(ui.ctx(), 14.0),
                        if is_mine { ACCENT } else { MUTED },
                    );
                }
                ui.painter().rect_stroke(
                    icon_rect,
                    icon_rad,
                    Stroke::new(
                        1.0_f32,
                        if is_mine {
                            with_alpha(ACCENT, 0.45)
                        } else {
                            HAIRLINE
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(text_bold(ui.ctx(), name, 15.0).color(TEXT));
                        if is_mine {
                            accent_badge(ui, "In launcher");
                        }
                        if stats.has_os("Windows") && !linux_only {
                            platform_badge(ui, "Windows");
                        }
                        if stats.has_os("Linux") || linux_only {
                            platform_badge(ui, "Linux");
                        }
                        for vendor in ["NVIDIA", "AMD", "Intel"] {
                            let has_reports =
                                stats.has_vendor_reports(vendor) || stats.vendor_fps(vendor).is_some();
                            let declared = stats.has_vendor_declared(vendor);
                            if has_reports || declared {
                                vendor_badge_declared(ui, vendor, has_reports);
                            }
                        }
                    });
                    if let Some(repo) = stats.repo.as_deref().filter(|r| !r.is_empty()) {
                        ui.label(RichText::new(repo).monospace().size(11.0).color(MUTED));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(text_bold(ui.ctx(), format_score(score), 17.5).color(ACCENT));
                    milestone_badge(ui, &reached);
                    if let Some(bid) = lucid_build_id {
                        if ui
                            .add(
                                egui::Button::new(
                                    text_semibold(ui.ctx(), "Open", 11.5).color(TEXT),
                                )
                                .fill(RAISED)
                                .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                                .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                                .min_size(egui::vec2(54.0, 28.0)),
                            )
                            .clicked()
                        {
                            selected_lucid = Some(bid.to_string());
                        }
                    }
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

            ui.add_space(8.0);
            progress_bar_full(ui, (score / 100.0) as f32, 7.0, ACCENT);
            ui.add_space(8.0);

            let avail_m = ui.available_width();
            if avail_m >= 360.0 && (stats.gta.fps > 0.0 || stats.gta.render > 0.0) {
                let gap = 18.0;
                let bar_w = ((avail_m - gap) * 0.5).floor();
                let fps_val = if stats.gta.fps > 0.0 {
                    format!("{} fps", format_fps(stats.gta.fps))
                } else {
                    "-".to_string()
                };
                let fid_val = if stats.gta.render > 0.0 {
                    format!("{:.0}%", stats.gta.render * 100.0)
                } else {
                    "-".to_string()
                };
                let fps_frac = (stats.gta.fps / 60.0) as f32;
                let fid_frac = stats.gta.render as f32;
                let fid_color = if stats.gta.render >= 0.9 {
                    SUCCESS
                } else if stats.gta.render >= 0.65 {
                    AMBER
                } else {
                    ACCENT
                };
                two_columns(
                    ui,
                    &mut (),
                    bar_w,
                    gap,
                    bar_w,
                    |ui, _| draw_mini_metric_bar(ui, "Frame rate", &fps_val, fps_frac, BLUE, bar_w),
                    |ui, _| {
                        draw_mini_metric_bar(
                            ui,
                            "Graphical fidelity",
                            &fid_val,
                            fid_frac,
                            fid_color,
                            bar_w,
                        )
                    },
                );
                ui.add_space(6.0);
            }

            let testers = stats.display_testers();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                if let (Some(vram), Some(ram)) = (stats.gta.vram_gb, stats.gta.ram_gb) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(
                            text_semibold(ui.ctx(), format!("{vram:.0}/{ram:.0} GB"), 11.0)
                                .color(TEXT),
                        );
                        ui.label(RichText::new(" VRAM/RAM").size(11.0).color(MUTED));
                    });
                }
                if testers > 0 {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (g, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        draw_mini_people_glyph(ui.painter(), g.center(), MUTED);
                        ui.label(text_semibold(ui.ctx(), testers.to_string(), 11.0).color(TEXT));
                        ui.label(RichText::new("testers").size(11.0).color(MUTED));
                    });
                }
                if let Some(cph) = stats.crashes_per_hour {
                    let bolt_col = if cph <= 0.15 {
                        SUCCESS
                    } else if cph <= 0.5 {
                        AMBER
                    } else {
                        DANGER
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (g, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        draw_mini_bolt_glyph(ui.painter(), g.center(), bolt_col);
                        ui.label(
                            text_semibold(ui.ctx(), format!("{cph:.2}/h"), 11.0).color(TEXT),
                        );
                        ui.label(RichText::new("crashes").size(11.0).color(MUTED));
                    });
                }
            });
        });
    if is_mine {
        let r = row.response.rect;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(r.left(), r.top() + 8.0),
                egui::pos2(r.left() + 3.0, r.bottom() - 8.0),
            ),
            CornerRadius::same(2),
            ACCENT,
        );
    }
    selected_lucid
}

fn progress_bar_full(ui: &mut egui::Ui, fraction: f32, height: f32, color: Color32) {
    let width = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same((height / 2.0).round() as u8);
    painter.rect_filled(rect, radius, RAISED);
    let fill = rect.shrink2(egui::vec2(1.0, 1.0));
    let fill_w = (fill.width() * fraction.clamp(0.0, 1.0)).max(0.0);
    if fill_w > 0.0 {
        let fill_rect = egui::Rect::from_min_size(fill.min, egui::vec2(fill_w, fill.height()));
        painter.rect_filled(fill_rect, radius, color);
    }
    for pct in [0.06_f32, 0.12, 0.18, 0.24, 0.30] {
        let x = rect.left() + rect.width() * pct;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            Stroke::new(1.0_f32, with_alpha(BG, 0.5)),
        );
    }
}

fn draw_mods(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let values = core.values(&build.id);
    let pw_id = model::portwatch_id(build, &values);
    let build_id = build.id.clone();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.add_sized(
            [200.0, 28.0],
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
                .corner_radius(CornerRadius::same(RADIUS_INNER))
                .inner_margin(Margin::symmetric(12, 8))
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
    let slice: Vec<&portwatch::ModEntry> = matching.iter().copied().take(shown).collect();
    let avail_w = ui.available_width();
    if avail_w >= 720.0 && slice.len() > 1 {
        let gap = 12.0;
        let col_w = ((avail_w - gap) * 0.5).floor();
        for pair in slice.chunks(2) {
            let first = pair[0];
            let second = pair.get(1).copied();
            let first_inst = state.installed.has(&first.id, &build_id);
            let second_inst = second
                .map(|e| state.installed.has(&e.id, &build_id))
                .unwrap_or(false);
            let first_thumb = first
                .gh
                .image
                .as_deref()
                .and_then(|u| state.media.get(ui.ctx(), u, 280))
                .or_else(|| {
                    first
                        .gh
                        .avatar
                        .as_deref()
                        .and_then(|u| state.media.get(ui.ctx(), u, 96))
                });
            let second_thumb = second.and_then(|e| {
                e.gh.image
                    .as_deref()
                    .and_then(|u| state.media.get(ui.ctx(), u, 280))
                    .or_else(|| {
                        e.gh.avatar
                            .as_deref()
                            .and_then(|u| state.media.get(ui.ctx(), u, 96))
                    })
            });
            two_columns(
                ui,
                &mut pending,
                col_w,
                gap,
                col_w,
                |ui, pending| {
                    draw_mod_card(
                        ui,
                        first,
                        &pw_id,
                        all_builds,
                        first_inst,
                        installing.as_deref() == Some(first.id.as_str()),
                        busy,
                        first_thumb.as_ref(),
                        pending,
                    );
                },
                |ui, pending| {
                    if let Some(entry) = second {
                        draw_mod_card(
                            ui,
                            entry,
                            &pw_id,
                            all_builds,
                            second_inst,
                            installing.as_deref() == Some(entry.id.as_str()),
                            busy,
                            second_thumb.as_ref(),
                            pending,
                        );
                    }
                },
            );
            ui.add_space(10.0);
        }
    } else {
        for entry in slice {
            let thumb = entry
                .gh
                .image
                .as_deref()
                .and_then(|u| state.media.get(ui.ctx(), u, 280))
                .or_else(|| {
                    entry
                        .gh
                        .avatar
                        .as_deref()
                        .and_then(|u| state.media.get(ui.ctx(), u, 96))
                });
            draw_mod_card(
                ui,
                entry,
                &pw_id,
                all_builds,
                state.installed.has(&entry.id, &build_id),
                installing.as_deref() == Some(entry.id.as_str()),
                busy,
                thumb.as_ref(),
                &mut pending,
            );
            ui.add_space(8.0);
        }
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
    thumb: Option<&TextureHandle>,
    actions: &mut Vec<Action>,
) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(98.0);
            ui.horizontal(|ui| {
                let (thumb_rect, _) =
                    ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
                let rad = CornerRadius::same(RADIUS_INNER);
                if let Some(tex) = thumb {
                    ui.painter().rect_filled(thumb_rect, rad, RAISED);
                    egui::Image::new(tex)
                        .fit_to_exact_size(egui::vec2(48.0, 48.0))
                        .corner_radius(rad)
                        .paint_at(ui, thumb_rect);
                } else {
                    let letter = entry
                        .name
                        .chars()
                        .next()
                        .unwrap_or('M')
                        .to_uppercase()
                        .to_string();
                    ui.painter().rect_filled(thumb_rect, rad, RAISED);
                    ui.painter().text(
                        thumb_rect.center(),
                        Align2::CENTER_CENTER,
                        letter,
                        font_bold(ui.ctx(), 18.0),
                        MUTED,
                    );
                }
                ui.painter().rect_stroke(
                    thumb_rect,
                    rad,
                    Stroke::new(1.0_f32, HAIRLINE),
                    egui::StrokeKind::Inside,
                );
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                text_bold(ui.ctx(), truncate(&entry.name, 28), 14.0).color(TEXT),
                            );
                            if !entry.category.trim().is_empty() {
                                ui.label(RichText::new(&entry.category).size(10.5).color(MUTED));
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if installed {
                                tinted_badge(ui, "Installed", SUCCESS);
                            } else if installing {
                                ui.label(
                                    text_semibold(ui.ctx(), "Downloading...", 11.5).color(AMBER),
                                );
                            } else if ui
                                .add_enabled(
                                    !busy && !entry.repo.trim().is_empty(),
                                    egui::Button::new(
                                        text_semibold(ui.ctx(), "Install", 12.0).color(TEXT),
                                    )
                                    .fill(RAISED)
                                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                                    .min_size(egui::vec2(64.0, 26.0)),
                                )
                                .clicked()
                            {
                                actions.push(Action::InstallMod {
                                    mod_id: entry.id.clone(),
                                    name: entry.name.clone(),
                                    repo: entry.repo.clone(),
                                });
                            }
                        });
                    });
                    let description = entry.description();
                    if !description.trim().is_empty() {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(truncate(description, 110))
                                .size(11.5)
                                .color(MUTED),
                        );
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let works_text = if all_builds || pw_id.is_empty() {
                    if entry.works.is_empty() {
                        "No build reports".to_string()
                    } else {
                        format!(
                            "Works: {}",
                            entry
                                .works
                                .iter()
                                .take(2)
                                .map(|works| format!("{} {}/{}", works.name, works.yes, works.n))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    }
                } else {
                    match entry.works_on(pw_id) {
                        Some(works) => format!("Verified {}/{} on {pw_id}", works.yes, works.n),
                        None => "Untested on this build".to_string(),
                    }
                };
                let works_color =
                    if !all_builds && !pw_id.is_empty() && entry.works_on(pw_id).is_none() {
                        AMBER
                    } else if !entry.works.is_empty() {
                        SUCCESS
                    } else {
                        MUTED
                    };
                ui.label(text_semibold(ui.ctx(), works_text, 11.0).color(works_color));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let (g, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    draw_star_glyph(ui.painter(), g.center(), 4.3, AMBER);
                    ui.label(RichText::new(entry.stars().to_string()).size(11.0).color(MUTED));
                });
                if let Some(licence) = entry.gh.licence.as_deref() {
                    ui.label(RichText::new(licence).size(11.0).color(MUTED));
                }
                if !entry.repo.trim().is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Repo").size(11.0).color(MUTED))
                                .frame(false),
                        )
                        .clicked()
                {
                    actions.push(Action::OpenUrl(portwatch::repo_url(&entry.repo)));
                }
                if let Some(tag) = entry.release_tag() {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tag).monospace().size(10.5).color(MUTED),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        actions.push(Action::OpenUrl(portwatch::release_page_url(&entry.repo)));
                    }
                }
            });
        });
}

fn draw_overview_config(
    ui: &mut egui::Ui,
    build: &Build,
    vals: &mut BuildValues,
    state: &mut UiState,
    protons: &[String],
) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(text_bold(ui.ctx(), "Launch & runtime", 14.5).color(TEXT));
            ui.add_space(10.0);

            if build.has_gui_launcher() {
                let mut skip_launcher = vals.skip_launcher;
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            text_semibold(ui.ctx(), "Skip built-in launcher", 13.0).color(TEXT),
                        );
                        ui.label(
                            RichText::new(if skip_launcher {
                                format!(
                                    "Launches the game directly with Lucid's options for {}.",
                                    build.name
                                )
                            } else {
                                format!("Opens {}'s built-in GUI launcher first.", build.name)
                            })
                            .size(11.5)
                            .color(MUTED),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if toggle_switch(ui, ("skip-launcher", build.id.as_str()), &mut skip_launcher)
                        {
                            vals.skip_launcher = skip_launcher;
                            state
                                .actions
                                .push(Action::SkipLauncherToggled(skip_launcher));
                        }
                    });
                });
                ui.add_space(12.0);
                hairline(ui);
                ui.add_space(12.0);
            }

            if !build.is_native() && !cfg!(windows) {
                egui::Grid::new("overview-runtime-grid")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .min_col_width(60.0)
                    .show(ui, |ui| {
                        if let Some(runner_env) = build.runner_env.as_deref() {
                            if !runner_env.trim().is_empty() && !build.runners.is_empty() {
                                ui.label(text_semibold(ui.ctx(), "Runner", 12.0).color(MUTED));
                                ui.horizontal(|ui| {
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
                                            .monospace()
                                            .size(11.0)
                                            .color(MUTED),
                                    );
                                });
                                ui.end_row();
                            }
                        }
                        ui.label(text_semibold(ui.ctx(), "Proton", 12.0).color(MUTED));
                        ui.horizontal(|ui| {
                            let current_proton = if vals.proton.trim().is_empty() {
                                "(auto-detect)".to_string()
                            } else {
                                vals.proton.clone()
                            };
                            let mut selected = current_proton.clone();
                            let combo_w = (ui.available_width() - 96.0).clamp(140.0, 380.0);
                            egui::ComboBox::from_id_salt("proton-select")
                                .width(combo_w)
                                .selected_text(selected.clone())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut selected,
                                        String::new(),
                                        "(auto-detect)",
                                    );
                                    for p in protons {
                                        ui.selectable_value(&mut selected, p.clone(), p);
                                    }
                                    if !vals.proton.trim().is_empty()
                                        && !protons.iter().any(|p| p == &vals.proton)
                                    {
                                        let shown = vals.proton.clone();
                                        ui.selectable_value(
                                            &mut selected,
                                            vals.proton.clone(),
                                            shown,
                                        );
                                    }
                                });
                            if selected != current_proton {
                                vals.proton = selected;
                            }
                            if ui.button("Browse...").clicked() {
                                state.actions.push(Action::BrowseProton);
                            }
                        });
                        ui.end_row();
                        ui.label(text_semibold(ui.ctx(), "Prefix", 12.0).color(MUTED));
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 96.0).clamp(130.0, 380.0);
                            ui.add_sized(
                                [width, 28.0],
                                TextEdit::singleline(&mut vals.prefix)
                                    .hint_text(&build.prefix_default),
                            );
                            if ui.button("Folder...").clicked() {
                                state.actions.push(Action::BrowsePrefix);
                            }
                        });
                        ui.end_row();
                    });
                if build.linux_proton {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Direct Proton launch (no run.sh). Proton Experimental is recommended on NVIDIA.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                }
            } else {
                ui.label(
                    RichText::new(if build.is_native() {
                        "Executes directly as a native Linux runtime without Wine or Proton."
                    } else {
                        "Executes directly as a native Windows build without an emulation wrapper."
                    })
                    .size(12.5)
                    .color(MUTED),
                );
            }

            ui.add_space(14.0);
            hairline(ui);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Changes apply to future launches of this build.")
                        .size(11.0)
                        .color(MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                text_semibold(ui.ctx(), "Save changes", 12.5).color(TEXT),
                            )
                            .fill(RAISED)
                            .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                            .min_size(egui::vec2(110.0, 30.0)),
                        )
                        .clicked()
                    {
                        state.actions.push(Action::Save);
                    }
                });
            });
        });
}

fn draw_readiness_row(ui: &mut egui::Ui, label: &str, status: &str, ok: bool) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot.center(), 3.5, if ok { SUCCESS } else { AMBER });
        ui.label(RichText::new(label).size(12.0).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                text_semibold(ui.ctx(), status, 12.0).color(if ok { TEXT } else { AMBER }),
            );
        });
    });
}

fn draw_overview_actions(
    ui: &mut egui::Ui,
    build: &Build,
    game_path_set: bool,
    meta: &Option<BuildMeta>,
    state: &mut UiState,
    full_width: bool,
) {
    let updating = state.updating_build.as_deref() == Some(build.id.as_str());
    let deleting = state.deleting_build.as_deref() == Some(build.id.as_str());
    let run_missing = meta.as_ref().map(|m| m.run_missing).unwrap_or(false);
    let build_dir_exists = meta
        .as_ref()
        .map(|m| std::fs::symlink_metadata(&m.path).is_ok())
        .unwrap_or(false);
    let is_custom = model::entry_template(crate::DEFAULT_REGISTRY, &build.id).is_none();
    let any_busy = state.running
        || state.updating_build.is_some()
        || state.installing_build.is_some()
        || state.downloading_build.is_some()
        || state.deleting_build.is_some();
    let native = build.is_native();
    let direct_proton = build.uses_direct_proton(cfg!(windows));
    let supports_install = meta.as_ref().map(|m| m.supports_install).unwrap_or(false);
    let has_update = meta.as_ref().map(|m| m.has_update).unwrap_or(false);

    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(text_bold(ui.ctx(), "Readiness & maintenance", 14.5).color(TEXT));
            ui.add_space(10.0);

            draw_readiness_row(
                ui,
                "Build files",
                if run_missing { "Missing" } else { "Installed" },
                !run_missing,
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    3.5,
                    if game_path_set { SUCCESS } else { AMBER },
                );
                ui.label(RichText::new("Game folder").size(12.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if game_path_set {
                        ui.label(text_semibold(ui.ctx(), "Configured", 12.0).color(TEXT));
                    } else if ui
                        .add(
                            egui::Button::new(
                                text_semibold(ui.ctx(), "Set path ->", 12.0).color(ACCENT),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        state.page = Page::Settings;
                    }
                });
            });
            ui.add_space(4.0);
            let save_mode = match build.data_mode.as_str() {
                "isolated" => "Isolated settings + shared saves",
                "portable" => "Portable folder + shared saves",
                _ => "Shared save directory",
            };
            draw_readiness_row(ui, "Save storage", save_mode, true);

            ui.add_space(12.0);
            hairline(ui);
            ui.add_space(12.0);

            let btn_size = if full_width {
                egui::vec2(ui.available_width(), 30.0)
            } else {
                egui::vec2(0.0, 28.0)
            };
            let mut show_buttons = |ui: &mut egui::Ui| {
                let update_label = if updating {
                    "Updating..."
                } else {
                    "Update build"
                };
                if ui
                    .add_enabled(
                        !any_busy && has_update && !run_missing,
                        egui::Button::new(update_label).min_size(btn_size),
                    )
                    .clicked()
                {
                    state.actions.push(Action::Update);
                }
                if !native
                    && !direct_proton
                    && !cfg!(windows)
                    && ui
                        .add_enabled(
                            !any_busy,
                            egui::Button::new("Check setup").min_size(btn_size),
                        )
                        .clicked()
                {
                    state.actions.push(Action::CheckSetup);
                }
                if (native || direct_proton || cfg!(windows))
                    && !build.effective_setup_command().is_empty()
                    && ui
                        .add_enabled(
                            !any_busy && !run_missing,
                            egui::Button::new("Setup runtime").min_size(btn_size),
                        )
                        .clicked()
                {
                    state.actions.push(Action::CheckSetup);
                }
                if !native
                    && !direct_proton
                    && !cfg!(windows)
                    && supports_install
                    && ui
                        .add_enabled(
                            !any_busy,
                            egui::Button::new("Install shader compiler").min_size(btn_size),
                        )
                        .clicked()
                {
                    state.actions.push(Action::InstallCompiler);
                }
                if full_width {
                    ui.add_space(4.0);
                    hairline(ui);
                    ui.add_space(4.0);
                }
                let delete_label = if deleting {
                    "Deleting..."
                } else {
                    "Delete build"
                };
                let can_delete = !any_busy && (build_dir_exists || is_custom);
                let delete_btn =
                    egui::Button::new(RichText::new(delete_label).color(if can_delete {
                        DANGER
                    } else {
                        MUTED
                    }))
                    .stroke(Stroke::new(
                        1.0_f32,
                        if can_delete {
                            with_alpha(DANGER, 0.55)
                        } else {
                            HAIRLINE
                        },
                    ))
                    .min_size(btn_size);
                if ui.add_enabled(can_delete, delete_btn).clicked() {
                    state.delete_remove_entry = is_custom;
                    state.delete_unshared = true;
                    state.delete_prompt = Some(build.id.clone());
                }
            };

            if full_width {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    show_buttons(ui);
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 8.0);
                    show_buttons(ui);
                });
            }
        });
}

fn draw_fidelity_card(ui: &mut egui::Ui, stats: &portwatch::BuildStats) {
    let ordered = [
        ("lighting", "Lighting"),
        ("shadows", "Shadows"),
        ("textures", "Textures"),
        ("characters", "Characters"),
        ("vegetation", "Vegetation"),
        ("water", "Water"),
        ("sky", "Sky"),
        ("reflections", "Reflections"),
        ("raytracing", "Ray tracing"),
        ("vehicles", "Vehicles"),
        ("hud", "HUD"),
    ];
    let present: Vec<(&str, f64)> = ordered
        .iter()
        .filter_map(|(key, label)| stats.features.get(*key).copied().map(|v| (*label, v)))
        .collect();
    if present.is_empty() {
        return;
    }
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(text_bold(ui.ctx(), "Visual fidelity breakdown", 14.5).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if stats.gta.render > 0.0 {
                        tinted_badge(
                            ui,
                            &format!("{:.0}% overall", stats.gta.render * 100.0),
                            if stats.gta.render >= 0.9 {
                                SUCCESS
                            } else if stats.gta.render >= 0.65 {
                                AMBER
                            } else {
                                ACCENT
                            },
                        );
                    }
                });
            });
            ui.add_space(10.0);
            let avail = ui.available_width();
            let cols = if avail >= 620.0 {
                3
            } else if avail >= 420.0 {
                2
            } else {
                1
            };
            let gap = 16.0;
            let cell_w = ((avail - gap * ((cols - 1) as f32)) / (cols as f32)).floor();
            for chunk in present.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (label, val) in chunk {
                        let frac = (*val as f32).clamp(0.0, 1.0);
                        let col = if frac >= 0.9 {
                            SUCCESS
                        } else if frac >= 0.65 {
                            AMBER
                        } else {
                            ACCENT
                        };
                        draw_mini_metric_bar(
                            ui,
                            label,
                            &format!("{:.0}%", frac * 100.0),
                            frac,
                            col,
                            cell_w,
                        );
                    }
                });
                ui.add_space(8.0);
            }
        });
}

fn draw_overview(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let build_id = build.id.clone();
    let protons = state.protons.clone();
    let meta = state.meta.clone();
    let game_path_set = !core.settings.game_path.trim().is_empty();
    let vals: &mut BuildValues = core.settings.builds.entry(build_id.clone()).or_default();
    let pw_id = model::portwatch_id(build, vals);
    let pw_stats = state
        .portwatch
        .as_ref()
        .and_then(|s| s.build_stats(&pw_id))
        .cloned();
    let total_w = ui.available_width();

    if total_w >= 680.0 {
        let gap = 14.0;
        let right_w = (total_w * 0.36).clamp(240.0, 310.0).floor();
        let left_w = (total_w - right_w - gap).max(320.0);
        let mut ctx_pair = (vals, state);
        two_columns(
            ui,
            &mut ctx_pair,
            left_w,
            gap,
            right_w,
            |ui, (vals, state)| draw_overview_config(ui, build, vals, state, &protons),
            |ui, (_, state)| draw_overview_actions(ui, build, game_path_set, &meta, state, true),
        );
    } else {
        draw_overview_config(ui, build, vals, state, &protons);
        ui.add_space(12.0);
        draw_overview_actions(ui, build, game_path_set, &meta, state, false);
    }
    if let Some(stats) = pw_stats.as_ref() {
        if !stats.features.is_empty() {
            ui.add_space(14.0);
            draw_fidelity_card(ui, stats);
        }
    }
}

fn draw_options(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState, build: &Build) {
    let build_id = build.id.clone();
    let vals: &mut BuildValues = core.settings.builds.entry(build_id.clone()).or_default();

    let visible_options: Vec<&BuildOption> = build
        .options
        .iter()
        .filter(|option| option.supported_on_current_os())
        .collect();
    if !visible_options.is_empty() {
        egui::Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_CARD))
            .inner_margin(Margin::symmetric(18, 16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(text_bold(ui.ctx(), "Graphics & compatibility layer", 14.5).color(TEXT));
                ui.add_space(10.0);
                let total = visible_options.len();
                for (idx, option) in visible_options.into_iter().enumerate() {
                    draw_option(ui, build, vals, option, state);
                    if idx + 1 < total {
                        ui.add_space(6.0);
                        hairline(ui);
                        ui.add_space(6.0);
                    }
                }
            });
        ui.add_space(14.0);
    }

    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(text_bold(ui.ctx(), "Launch overrides", 14.5).color(TEXT));
            ui.add_space(10.0);
            egui::Grid::new("advanced-grid")
                .num_columns(2)
                .spacing([20.0, 10.0])
                .min_col_width(96.0)
                .show(ui, |ui| {
                    ui.label(text_semibold(ui.ctx(), "Extra args", 12.0).color(MUTED));
                    let width = (ui.available_width() - 10.0).max(160.0);
                    ui.add_sized(
                        [width, 28.0],
                        TextEdit::singleline(&mut vals.extra_args).hint_text("Extra launch flags"),
                    );
                    ui.end_row();
                    ui.label(text_semibold(ui.ctx(), "Extra env", 12.0).color(MUTED));
                    ui.add_sized(
                        [width, 56.0],
                        TextEdit::multiline(&mut vals.extra_env)
                            .desired_rows(2)
                            .hint_text("KEY=value per line"),
                    );
                    ui.end_row();
                    ui.label(text_semibold(ui.ctx(), "PortWatch id", 12.0).color(MUTED));
                    ui.add_sized(
                        [width, 28.0],
                        TextEdit::singleline(&mut vals.portwatch_id).hint_text(
                            if build.portwatch.trim().is_empty() {
                                "PortWatch build id"
                            } else {
                                "Override the registry PortWatch build id"
                            },
                        ),
                    );
                    ui.end_row();
                });
            ui.add_space(12.0);
            hairline(ui);
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            text_semibold(ui.ctx(), "Save changes", 12.5).color(TEXT),
                        )
                        .fill(RAISED)
                        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .min_size(egui::vec2(110.0, 30.0)),
                    )
                    .clicked()
                {
                    state.actions.push(Action::Save);
                }
            });
        });
}

fn draw_saves(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    let avail = ui.available_width();
    let draw_shared = |ui: &mut egui::Ui, state: &mut UiState| {
        egui::Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_CARD))
            .inner_margin(Margin::symmetric(18, 16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height(108.0);
                ui.label(text_bold(ui.ctx(), "Shared save directory", 14.5).color(TEXT));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(&core.settings.saves_dir)
                        .monospace()
                        .size(12.0)
                        .color(TEXT),
                );
                ui.add_space(4.0);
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
                if ui
                    .add(
                        egui::Button::new(
                            text_semibold(ui.ctx(), "Open save folder", 12.0).color(TEXT),
                        )
                        .fill(RAISED)
                        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .min_size(egui::vec2(0.0, 30.0)),
                    )
                    .clicked()
                {
                    state.actions.push(Action::OpenSaves);
                }
            });
    };
    let draw_backups = |ui: &mut egui::Ui, state: &mut UiState| {
        egui::Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_CARD))
            .inner_margin(Margin::symmetric(18, 16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height(108.0);
                ui.label(text_bold(ui.ctx(), "Snapshots & recovery", 14.5).color(TEXT));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Automatic .tar.gz snapshots protect your shared saves before every gameplay launch.",
                    )
                    .size(12.0)
                    .color(MUTED),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if ui
                        .add(
                            egui::Button::new(
                                text_bold(ui.ctx(), "Backup now", 12.5).color(ACCENT_INK),
                            )
                            .fill(ACCENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                            .min_size(egui::vec2(106.0, 30.0)),
                        )
                        .clicked()
                    {
                        state.actions.push(Action::BackupNow);
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                text_semibold(ui.ctx(), "Restore...", 12.0).color(TEXT),
                            )
                            .fill(RAISED)
                            .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                            .min_size(egui::vec2(96.0, 30.0)),
                        )
                        .clicked()
                    {
                        state.actions.push(Action::RestorePrompt);
                    }
                });
            });
    };

    if avail >= 680.0 {
        let gap = 14.0;
        let col_w = ((avail - gap) * 0.5).floor();
        two_columns(
            ui,
            state,
            col_w,
            gap,
            col_w,
            |ui, state| draw_shared(ui, state),
            |ui, state| draw_backups(ui, state),
        );
    } else {
        draw_shared(ui, state);
        ui.add_space(12.0);
        draw_backups(ui, state);
    }
}

fn draw_settings(ui: &mut egui::Ui, core: &mut Core, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(text_bold(ui.ctx(), "Settings", 27.0).color(TEXT));
            ui.label(
                RichText::new("Global game location, shared saves, overlays, and startup behavior.")
                    .size(12.5)
                    .color(MUTED),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(text_bold(ui.ctx(), "Save changes", 13.0).color(ACCENT_INK))
                        .fill(ACCENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                        .min_size(egui::vec2(118.0, 34.0)),
                )
                .clicked()
            {
                state.actions.push(Action::Save);
            }
        });
    });
    ui.add_space(16.0);

    let mut game_path = core.settings.game_path.clone();
    let mut mangohud = core.settings.mangohud;
    let mut mangohud_config = core.settings.mangohud_config.clone();
    let mut drpc = core.settings.drpc;
    let mut backup_keep = core.settings.backup_keep;
    let mut backup_before = core.settings.backup_before_launch;
    let mut saves_dir = core.settings.saves_dir.clone();
    let mut auto_launch = core.settings.auto_launch;
    let mut auto_update = core.settings.auto_update;
    let mut default_build = core.settings.current_build.clone();
    let mut hidden = core.settings.hide_legacy_builds.clone();

    // Game & Shared Saves panel
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(text_bold(ui.ctx(), "Game & shared saves", 14.5).color(TEXT));
            ui.add_space(10.0);
            ui.label(text_semibold(ui.ctx(), "Game executable or folder", 12.5).color(TEXT));
            ui.label(
                RichText::new("Shared across every build in Lucid.")
                    .size(11.5)
                    .color(MUTED),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 160.0).max(120.0);
                ui.add_sized(
                    [width, 28.0],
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

            ui.label(text_semibold(ui.ctx(), "Shared save folder", 12.5).color(TEXT));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 84.0).max(160.0);
                ui.add_sized(
                    [width, 28.0],
                    TextEdit::singleline(&mut saves_dir).hint_text("Shared data folder"),
                );
                if ui.button("Folder...").clicked() {
                    state.actions.push(Action::BrowseSaves);
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(text_semibold(ui.ctx(), "Backup before launch", 13.0).color(TEXT));
                    ui.label(
                        RichText::new("Snapshots the shared save folder prior to starting gameplay.")
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    toggle_switch(ui, "set-backup-before", &mut backup_before);
                    ui.add_space(16.0);
                    ui.add(egui::DragValue::new(&mut backup_keep).range(1..=200));
                    ui.label(RichText::new("Keep:").size(12.0).color(MUTED));
                });
            });
        });

    ui.add_space(14.0);

    // Startup, Overlay & Integration panel
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(text_bold(ui.ctx(), "Behavior & integrations", 14.5).color(TEXT));
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(text_semibold(ui.ctx(), "Default build", 13.0).color(TEXT));
                    ui.label(
                        RichText::new("Selected when Lucid starts.")
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let current_name = core
                        .builds
                        .iter()
                        .filter(|build| build.visible_on_current_os(&core.values(&build.id)))
                        .find(|build| build.id == default_build)
                        .map(|build| build.name.clone())
                        .unwrap_or_else(|| "Select a build".to_string());
                    egui::ComboBox::from_id_salt("default-build")
                        .width(190.0)
                        .selected_text(current_name)
                        .show_ui(ui, |ui| {
                            for build in core
                                .builds
                                .iter()
                                .filter(|build| build.visible_on_current_os(&core.values(&build.id)))
                            {
                                ui.selectable_value(
                                    &mut default_build,
                                    build.id.clone(),
                                    &build.name,
                                );
                            }
                        });
                });
            });
            ui.add_space(10.0);
            hairline(ui);
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        text_semibold(ui.ctx(), "Launch default build on open", 13.0).color(TEXT),
                    );
                    ui.label(
                        RichText::new("Starts gameplay immediately upon opening Lucid.")
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    toggle_switch(ui, "set-auto-launch", &mut auto_launch);
                });
            });

            if !cfg!(windows) {
                ui.add_space(10.0);
                hairline(ui);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(text_semibold(ui.ctx(), "MangoHud overlay", 13.0).color(TEXT));
                        ui.label(
                            RichText::new("Injects MangoHud performance metrics on Linux.")
                                .size(11.5)
                                .color(MUTED),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        toggle_switch(ui, "set-mangohud", &mut mangohud);
                    });
                });
                if mangohud {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Config").size(12.0).color(MUTED));
                        let width = (ui.available_width() - 10.0).max(180.0);
                        ui.add_sized(
                            [width, 28.0],
                            TextEdit::singleline(&mut mangohud_config).hint_text("MangoHud options"),
                        );
                    });
                }
            }

            ui.add_space(10.0);
            hairline(ui);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(text_semibold(ui.ctx(), "Discord Rich Presence", 13.0).color(TEXT));
                    ui.label(
                        RichText::new("Active only while the game is running.")
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if toggle_switch(ui, "set-drpc", &mut drpc) {
                        state.actions.push(Action::DrpcToggled(drpc));
                    }
                });
            });
        });

    ui.add_space(14.0);

    // Library visibility & Lucid updates
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(text_bold(ui.ctx(), "Visible builds in Library", 14.5).color(TEXT));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                for build in core
                    .builds
                    .iter()
                    .filter(|build| build.visible_on_current_os(&core.values(&build.id)))
                {
                    let mut visible = !hidden.iter().any(|id| id == &build.id);
                    filter_pill(ui, &build.name, &mut visible);
                    let currently_visible = !hidden.iter().any(|id| id == &build.id);
                    if visible != currently_visible {
                        if visible {
                            hidden.retain(|id| id != &build.id);
                        } else {
                            hidden.push(build.id.clone());
                        }
                    }
                }
            });

            ui.add_space(14.0);
            hairline(ui);
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(text_bold(ui.ctx(), "Lucid updates", 14.5).color(TEXT));
                    ui.label(
                        RichText::new(format!("Installed version: v{}", crate::updater::self_version()))
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.self_update_installed.is_some()
                        && ui
                            .add(
                                egui::Button::new(
                                    text_bold(ui.ctx(), "Restart now", 12.5).color(ACCENT_INK),
                                )
                                .fill(ACCENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                                .min_size(egui::vec2(0.0, 30.0)),
                            )
                            .clicked()
                    {
                        state.actions.push(Action::RestartSelf);
                    }
                    if ui
                        .add_enabled(
                            !state.self_updating,
                            egui::Button::new(if state.self_updating {
                                "Updating..."
                            } else {
                                "Check for updates"
                            })
                            .min_size(egui::vec2(0.0, 30.0)),
                        )
                        .clicked()
                    {
                        state.actions.push(Action::CheckSelfUpdate);
                    }
                });
            });
            if let Some(tag) = state.self_update_installed.as_deref() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Lucid {tag} is installed. Restart to apply."))
                        .size(11.5)
                        .color(SUCCESS),
                );
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(text_semibold(ui.ctx(), "Auto-update on launch", 13.0).color(TEXT));
                    ui.label(
                        RichText::new(if auto_update {
                            "Installs new Lucid releases automatically on startup and prompts to restart."
                        } else {
                            "Checks for new Lucid releases on startup and asks before downloading."
                        })
                        .size(11.5)
                        .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if toggle_switch(ui, "set-auto-update", &mut auto_update) {
                        state.actions.push(Action::AutoUpdateToggled(auto_update));
                    }
                });
            });
        });

    core.settings.mangohud = mangohud;
    core.settings.mangohud_config = mangohud_config;
    core.settings.backup_keep = backup_keep;
    core.settings.backup_before_launch = backup_before;
    core.settings.drpc = drpc;
    core.settings.game_path = game_path;
    core.settings.saves_dir = saves_dir;
    core.settings.auto_launch = auto_launch;
    core.settings.auto_update = auto_update;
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
            ui.horizontal(|ui| {
                ui.label(text_semibold(ui.ctx(), &label, 13.0).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if toggle_switch(
                        ui,
                        ("opt-switch", build.id.as_str(), option.key.as_str()),
                        &mut checked,
                    ) {
                        vals.options
                            .insert(option.key.clone(), Value::Bool(checked));
                    }
                });
            });
        }
        "env-dir" => {
            ui.horizontal(|ui| {
                ui.label(text_semibold(ui.ctx(), &label, 12.5).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Folder...").clicked() {
                        state.actions.push(Action::BrowseOption(option.key.clone()));
                    }
                    let mut text = model::value_as_string(&current);
                    let width = (ui.available_width() - 12.0).clamp(120.0, 340.0);
                    if ui
                        .add_sized([width, 28.0], TextEdit::singleline(&mut text))
                        .changed()
                    {
                        vals.options
                            .insert(option.key.clone(), Value::String(text.clone()));
                    }
                });
            });
        }
        "env-text" => {
            ui.horizontal(|ui| {
                ui.label(text_semibold(ui.ctx(), &label, 12.5).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut text = model::value_as_string(&current);
                    let width = (ui.available_width() - 12.0).clamp(140.0, 340.0);
                    if ui
                        .add_sized([width, 28.0], TextEdit::singleline(&mut text))
                        .changed()
                    {
                        vals.options
                            .insert(option.key.clone(), Value::String(text.clone()));
                    }
                });
            });
        }
        _ => {
            ui.horizontal(|ui| {
                ui.label(text_semibold(ui.ctx(), &label, 12.5).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                            if !text.trim().is_empty() && !option.values.iter().any(|v| v == &text)
                            {
                                let shown = text.clone();
                                ui.selectable_value(&mut text, shown.clone(), shown);
                            }
                        });
                    if model::value_as_string(&current) != text {
                        vals.options.insert(option.key.clone(), Value::String(text));
                    }
                });
            });
        }
    }
}

fn draw_activity_bar(ui: &mut egui::Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 4.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(2), RAISED);
    let t = ui.input(|i| i.time) as f32;
    let cycle = (t * 0.65).fract();
    let pill_w = (rect.width() * 0.28).max(48.0).min(rect.width());
    let span = rect.width() + pill_w;
    let x0 = (rect.left() - pill_w + span * cycle).max(rect.left());
    let x1 = (rect.left() - pill_w + span * cycle + pill_w).min(rect.right());
    if x1 > x0 {
        let pill =
            egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom()));
        ui.painter()
            .rect_filled(pill, CornerRadius::same(2), ACCENT);
    }
    ui.ctx().request_repaint();
}

fn draw_output(ui: &mut egui::Ui, state: &mut UiState, open_t: f32) {
    let busy = state.installing_build.is_some()
        || state.downloading_build.is_some()
        || state.updating_build.is_some()
        || state.deleting_build.is_some()
        || state.self_updating
        || state.installing_mod.is_some();
    if busy {
        draw_activity_bar(ui);
        ui.add_space(4.0);
    }
    ui.horizontal(|ui| {
        let (icon_rect, icon_resp) =
            ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
        draw_terminal_glyph(
            ui,
            icon_rect,
            if state.log_open { ACCENT } else { MUTED },
        );
        let label = if state.log_open {
            "Hide console"
        } else {
            "Console"
        };
        if icon_resp.clicked()
            || ui
                .add(
                    egui::Button::new(text_semibold(ui.ctx(), label, 12.0).color(if state.log_open {
                        TEXT
                    } else {
                        MUTED
                    }))
                    .frame(false),
                )
                .clicked()
        {
            state.log_open = !state.log_open;
        }
        if state.log_open {
            ui.add_space(18.0);
            if ui
                .add(egui::Button::new(RichText::new("Clear").size(12.0).color(MUTED)).frame(false))
                .clicked()
            {
                state.log.clear();
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let dot_col = if state.running {
                SUCCESS
            } else if busy {
                ACCENT
            } else {
                CARD_BORDER
            };
            ui.label(
                RichText::new(&state.status)
                    .size(11.5)
                    .color(if busy || state.running { TEXT } else { MUTED }),
            );
            let (dot, _) = ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 2.8, dot_col);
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
            .fill(BG)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_INNER))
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
                                        .color(TERMINAL_TEXT),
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
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if let Some((label, action)) = alert.action {
                    if ui
                        .add(
                            egui::Button::new(RichText::new(&label).color(ACCENT_INK))
                                .fill(ACCENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                                .min_size(egui::vec2(0.0, 28.0)),
                        )
                        .clicked()
                    {
                        state.alert = None;
                        state.actions.push(action);
                    }
                    if ui.button("Later").clicked() {
                        state.alert = None;
                    }
                } else if ui.button("OK").clicked() {
                    state.alert = None;
                }
            });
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
    let asset_glob = build.download.effective_asset_glob().to_string();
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
    if state.installing_build.as_deref() == Some(build_id.as_str()) {
        state.install_prompt = None;
        return;
    }
    let Some(build) = core.builds.iter().find(|build| build.id == build_id) else {
        state.install_prompt = None;
        return;
    };
    if !build.install_available() {
        state.install_prompt = None;
        return;
    }
    let values = core.values(&build.id);
    if !model::build_missing(build, &values) {
        state.install_prompt = None;
        return;
    }
    let name = build.name.clone();
    let hint = build.install_hint.clone();
    let url = build.install_url.clone();
    let auto_install = build.can_auto_install();
    let mut install = false;
    let mut open = false;
    let mut close = false;
    egui::Window::new("Install runtime")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(440.0);
            ui.label(format!("{name} is not installed."));
            if !hint.trim().is_empty() {
                ui.add_space(4.0);
                ui.label(hint);
            }
            if auto_install {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "This runs the installer in the background and streams output to the log drawer. It may take several minutes.",
                    )
                    .size(12.0)
                    .color(MUTED),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if auto_install && ui.button("Install").clicked() {
                    install = true;
                }
                if !url.trim().is_empty() && ui.button("Open project page").clicked() {
                    open = true;
                }
                let close_label = if auto_install { "Not now" } else { "Close" };
                if ui.button(close_label).clicked() {
                    close = true;
                }
            });
        });
    if install {
        state.install_prompt = None;
        state.actions.push(Action::InstallBuild {
            build_id: build.id.clone(),
        });
    } else if open {
        state.install_prompt = None;
        state.actions.push(Action::OpenUrl(url));
    } else if close {
        state.install_prompt = None;
    }
}

fn draw_delete_prompt(ctx: &egui::Context, core: &Core, state: &mut UiState) {
    let Some(build_id) = state.delete_prompt.clone() else {
        return;
    };
    if state.deleting_build.as_deref() == Some(build_id.as_str()) {
        state.delete_prompt = None;
        return;
    }
    let Some(build) = core.builds.iter().find(|build| build.id == build_id) else {
        state.delete_prompt = None;
        return;
    };
    let values = core.values(&build.id);
    let target = model::build_path(build, &values);
    let target_exists = std::fs::symlink_metadata(&target).is_ok();
    let is_custom = model::entry_template(crate::DEFAULT_REGISTRY, &build.id).is_none();
    let extras = model::unshared_cleanup_paths(
        build,
        &core.builds,
        &|id| core.values(id),
        &core.saves_dir(),
        &core.data_dir,
        &model::home_dir(),
        &core.settings.game_path,
        cfg!(windows),
    );
    let name = build.name.clone();
    let mut confirm = false;
    let mut cancel = false;
    egui::Window::new("Delete build")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(420.0);
            if target_exists {
                ui.label(format!("Delete installed files for {name}?"));
                ui.add_space(4.0);
                ui.monospace(target.display().to_string());
            } else {
                ui.label(format!("No installed folder found for {name}."));
            }
            if !extras.is_empty() {
                ui.add_space(8.0);
                ui.checkbox(
                    &mut state.delete_unshared,
                    "Also delete unshared cache, prefix, and logs",
                );
                if state.delete_unshared {
                    for extra in &extras {
                        ui.label(
                            RichText::new(format!("  {}", extra.display()))
                                .size(11.0)
                                .color(MUTED)
                                .monospace(),
                        );
                    }
                }
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("Shared saves, backups, and folders used by other builds are kept.")
                    .size(12.0)
                    .color(MUTED),
            );
            if is_custom {
                ui.add_space(6.0);
                ui.checkbox(
                    &mut state.delete_remove_entry,
                    "Also remove from launcher list",
                );
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let label = if target_exists || (!extras.is_empty() && state.delete_unshared) {
                    "Delete"
                } else {
                    "Remove entry"
                };
                let btn = egui::Button::new(RichText::new(label).color(DANGER_INK))
                    .fill(DANGER)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(RADIUS_CONTROL))
                    .min_size(egui::vec2(0.0, 28.0));
                if ui
                    .add_enabled(
                        target_exists || is_custom || (!extras.is_empty() && state.delete_unshared),
                        btn,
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
    if confirm {
        let remove_entry = is_custom && state.delete_remove_entry;
        let delete_unshared = !extras.is_empty() && state.delete_unshared;
        state.delete_prompt = None;
        state.actions.push(Action::DeleteBuild {
            build_id: build.id.clone(),
            remove_entry,
            delete_unshared,
        });
    } else if cancel {
        state.delete_prompt = None;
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
    let mut suggest_url: Option<String> = None;
    let has_path = !draft.path.as_os_str().is_empty();
    egui::Window::new("Add build")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(390.0);
            ui.label("Link an already-installed folder for a supported launcher.");
            ui.add_space(6.0);
            if ui.button("Choose folder...").clicked() {
                pick_folder = true;
            }
            if has_path {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.label(format!("Folder: {}", draft.path.display()));
                ui.label(format!("Launcher: {}", draft.template));
                ui.horizontal(|ui| {
                    ui.label("Display name:");
                    ui.text_edit_singleline(&mut draft.name);
                });
            }
            ui.add_space(10.0);
            hairline(ui);
            ui.add_space(8.0);
            ui.label(
                RichText::new("Suggest a launcher")
                    .size(12.5)
                    .color(TEXT),
            );
            ui.label(
                RichText::new(
                    "Open a GitHub issue on Lucid to request support for another launcher.",
                )
                .size(11.5)
                .color(MUTED),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_sized(
                    [260.0, 28.0],
                    TextEdit::singleline(&mut draft.github_url).hint_text("GitHub repository URL"),
                );
                if ui
                    .add_enabled(
                        !draft.github_url.trim().is_empty(),
                        egui::Button::new("Suggest on GitHub"),
                    )
                    .clicked()
                {
                    suggest_url = Some(draft.github_url.trim().to_string());
                }
            });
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
    if let Some(url) = suggest_url {
        state.actions.push(Action::SuggestLauncher(url));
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
                    [width, 28.0],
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
