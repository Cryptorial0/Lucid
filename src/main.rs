#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! VI Launcher: one launcher for LARP, LARP-AMD, VODKA and future forks.
//!
//! Builds are data. The compiled-in registry plus
//! `~/.config/vi-launcher/builds.json` describe install paths, options, update
//! sources and preserved files, so adding a build is a JSON entry.
//!
//! Save files live in one shared directory. Every build gets `LARP_LINUX_DATA`
//! pointing at it, so switching builds never copies saves around.

mod drpc;
mod model;
mod portwatch;
mod saves;
mod servers;
mod sysinfo;
mod ui;
mod updater;
mod util;

use model::{Build, Settings};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use eframe::egui;
use egui::Color32;
use ui::{Action, Alert, BuildMeta, UiState};

pub const APP_NAME: &str = "Lucid";
const DEFAULT_REGISTRY: &str = include_str!("../builds.default.json");
const FIRST_FRAME_MARKER: &str = "swap chain: presenting to a window";
const GAME_EXE_NAME: &str = "game_scarlett_master.exe";
const DRPC_CLIENT_ID: &str = "1445160676522856458";

pub enum Event {
    Log(String),
    FirstFrame,
    RunFinished(Option<i32>),
    SavesInfo(saves::SavesInfo),
    UpdateChecked(Result<CheckOutcome, String>),
    UpdateApplied {
        build_id: String,
        result: Result<String, String>,
    },
    BackupDone(Result<Option<PathBuf>, String>),
    RestoreDone(Result<Option<PathBuf>, String>),
    DrpcActive(bool),
    PortwatchLoaded(Result<portwatch::LoadResult, String>),
    ServersLoaded {
        installed: bool,
        /// `None` when the list on screen was still fresh.
        list: Option<Result<Vec<servers::Server>, servers::ListError>>,
    },
    ModPrepared(Result<portwatch::InstallPlan, String>),
    ModInstalled(Result<portwatch::InstalledMod, String>),
    ModUninstalled(Result<usize, String>),
    SelfUpdateChecked {
        manual: bool,
        result: Result<Option<updater::SelfUpdateInfo>, String>,
    },
    SelfUpdateApplied {
        tag: String,
        result: Result<PathBuf, String>,
    },
    SystemProfileLoaded(sysinfo::SystemProfile),
    BuildDownloaded {
        build_id: String,
        result: Result<String, String>,
    },
    InstallFinished {
        build_id: String,
        code: Option<i32>,
    },
    BuildCommandUpdated {
        build_id: String,
        code: Option<i32>,
    },
    BuildDeleted {
        build_id: String,
        remove_entry: bool,
        result: Result<Vec<PathBuf>, String>,
    },
}

pub enum CheckOutcome {
    UpToDate(String),
    Available(updater::UpdateInfo),
}

pub struct Core {
    pub builds: Vec<Build>,
    pub settings: Settings,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub log_dir: PathBuf,
    pub warnings: Vec<String>,
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

impl Core {
    pub fn new() -> Self {
        let config_dir = model::config_home().join("vi-launcher");
        let data_dir = model::data_home().join("vi-launcher");
        let legacy = vec![
            model::data_home().join("larp").join("data"),
            model::data_home().join("vodka").join("data"),
            model::data_home().join("tequila").join("data"),
            model::data_home().join("darner").join("data"),
            model::data_home().join("suspect-native").join("data"),
        ];
        Self::open(config_dir, data_dir, legacy, true)
    }

    pub fn open(
        config_dir: PathBuf,
        data_dir: PathBuf,
        legacy_dirs: Vec<PathBuf>,
        seed_legacy: bool,
    ) -> Self {
        let backups_dir = data_dir.join("backups");
        let log_dir = data_dir.join("logs");
        let default_saves = data_dir.join("saves");
        let mut warnings = Vec::new();
        for directory in [
            &config_dir,
            &data_dir,
            &backups_dir,
            &log_dir,
            &default_saves,
        ] {
            if let Err(err) = fs::create_dir_all(directory) {
                warnings.push(format!("{}: {err}", directory.display()));
            }
        }

        let settings_path = config_dir.join("settings.json");
        let mut fresh_settings = false;
        let mut settings = match fs::read_to_string(&settings_path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => settings,
                Err(err) => {
                    warnings.push(format!(
                        "{}: {err}; using defaults",
                        settings_path.display()
                    ));
                    fresh_settings = true;
                    Settings::default()
                }
            },
            Err(_) if seed_legacy => {
                fresh_settings = true;
                seed_from_legacy()
            }
            Err(_) => {
                fresh_settings = true;
                Settings::default()
            }
        };
        if fresh_settings || settings.saves_dir.trim().is_empty() {
            settings.saves_dir = default_saves.to_string_lossy().into_owned();
        }

        // One-time migration: MangoHud config was seeded into larp's extra_env.
        // Move it to the global setting so the sidebar Settings tab owns it.
        if let Some(larp) = settings.builds.get_mut("larp") {
            let parsed = model::parse_env_text(&larp.extra_env);
            if let Some(config) = parsed.get("MANGOHUD_CONFIG") {
                if !config.trim().is_empty() {
                    settings.mangohud_config = config.trim().to_string();
                }
            }
            let filtered: Vec<String> = larp
                .extra_env
                .lines()
                .filter(|line| !line.trim_start().starts_with("MANGOHUD_CONFIG="))
                .map(|line| line.to_string())
                .collect();
            larp.extra_env = filtered.join("\n");
        }

        let saves_dir = model::expand(&settings.saves_dir);
        let _ = fs::create_dir_all(&saves_dir);
        if !settings.migrated {
            let imported = saves::migrate(&saves_dir, &legacy_dirs);
            if !imported.is_empty() {
                warnings.push(format!(
                    "[saves] Imported existing saves from {}",
                    imported.join(", ")
                ));
            }
            settings.migrated = true;
        }

        let registry = model::load_registry(DEFAULT_REGISTRY, &config_dir.join("builds.json"));
        warnings.extend(registry.warnings);
        let mut core = Self {
            builds: registry.builds,
            settings,
            config_dir,
            data_dir,
            backups_dir,
            log_dir,
            warnings,
        };
        if core.settings.current_build.is_empty()
            || !core.builds.iter().any(|build| {
                build.id == core.settings.current_build
                    && build.visible_on_current_os(&core.values(&build.id))
            })
        {
            core.settings.current_build = core
                .builds
                .iter()
                .find(|build| build.visible_on_current_os(&core.values(&build.id)))
                .or_else(|| core.builds.first())
                .map(|build| build.id.clone())
                .unwrap_or_default();
        }
        if let Err(err) = core.save_settings() {
            core.warnings.push(err);
        }
        core
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn overlay_path(&self) -> PathBuf {
        self.config_dir.join("builds.json")
    }

    pub fn saves_dir(&self) -> PathBuf {
        model::expand(&self.settings.saves_dir)
    }

    pub fn prepare_build_saves(&self, build: &Build) -> Result<(), String> {
        if !cfg!(windows) && !build.linux_proton {
            return Ok(());
        }
        let mode = build.data_mode.trim();
        if mode != "portable" && mode != "isolated" {
            return Ok(());
        }
        let values = self.values(&build.id);
        let shared = self.saves_dir();
        let target = model::effective_build_data_dir(build, &values, &shared, cfg!(windows));
        let legacy = if cfg!(windows) && build.id == "darner" {
            Some(model::data_home().join("darner").join("data"))
        } else if cfg!(windows) && build.id == "suspect" {
            Some(model::data_home().join("suspect-native").join("data"))
        } else {
            None
        };
        saves::prepare_isolated_data_dir(&target, &shared, legacy.as_deref())
    }

    pub fn sync_build_saves_after_run(&self, build: &Build) {
        if !cfg!(windows) && !build.linux_proton {
            return;
        }
        let mode = build.data_mode.trim();
        if mode != "portable" && mode != "isolated" {
            return;
        }
        let values = self.values(&build.id);
        let shared = self.saves_dir();
        let target = model::effective_build_data_dir(build, &values, &shared, cfg!(windows));
        saves::sync_fallback_data_dir(&target, &shared);
    }

    pub fn save_settings(&self) -> Result<(), String> {
        let value = serde_json::to_value(&self.settings)
            .map_err(|err| format!("serialize settings: {err}"))?;
        util::write_json_atomic(&self.settings_path(), &value)
    }

    pub fn active_build(&self) -> Option<&Build> {
        if let Some(build) = self.builds.iter().find(|build| {
            build.id == self.settings.current_build
                && build.visible_on_current_os(&self.values(&build.id))
        }) {
            return Some(build);
        }
        self.builds
            .iter()
            .find(|build| build.visible_on_current_os(&self.values(&build.id)))
            .or_else(|| self.builds.first())
    }

    pub fn values(&self, build_id: &str) -> model::BuildValues {
        self.settings
            .builds
            .get(build_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn command(&self, build: &Build) -> Vec<String> {
        let values = self.values(&build.id);
        let saves = self.saves_dir().to_string_lossy().into_owned();
        model::build_command_with_saves(
            build,
            &values,
            &self.settings.game_path,
            &values.extra_args,
            &saves,
        )
    }

    pub fn dry_command(&self, build: &Build) -> Vec<String> {
        let values = self.values(&build.id);
        let saves = self.saves_dir().to_string_lossy().into_owned();
        model::build_dry_command_with_saves(
            build,
            &values,
            &self.settings.game_path,
            &values.extra_args,
            &saves,
        )
    }

    pub fn environment(&self, build: &Build) -> BTreeMap<String, String> {
        let values = self.values(&build.id);
        let prefix = if values.prefix.trim().is_empty() {
            build.prefix_default.clone()
        } else {
            values.prefix.clone()
        };
        let mut env = model::build_environment(
            build,
            &values,
            &self.settings.game_path,
            &prefix,
            &values.proton,
            &self.saves_dir(),
            &self.log_dir.join(format!("{}.log", build.id)),
        );
        if !cfg!(windows) && self.settings.mangohud {
            env.insert("MANGOHUD".to_string(), "1".to_string());
            let config = self.settings.mangohud_config.trim();
            if !config.is_empty() {
                env.insert("MANGOHUD_CONFIG".to_string(), config.to_string());
            }
        }
        env
    }

    pub fn reload_registry(&mut self) -> Vec<String> {
        let registry = model::load_registry(DEFAULT_REGISTRY, &self.overlay_path());
        self.builds = registry.builds;
        if self.builds.is_empty() {
            self.settings.current_build.clear();
        } else if !self.builds.iter().any(|build| {
            build.id == self.settings.current_build
                && build.visible_on_current_os(&self.values(&build.id))
        }) {
            self.settings.current_build = self
                .builds
                .iter()
                .find(|build| build.visible_on_current_os(&self.values(&build.id)))
                .unwrap_or(&self.builds[0])
                .id
                .clone();
        }
        registry.warnings
    }

    pub fn remove_overlay_build(&mut self, build_id: &str) -> Result<bool, String> {
        let overlay_path = self.overlay_path();
        if !overlay_path.is_file() {
            return Ok(false);
        }
        let text = fs::read_to_string(&overlay_path)
            .map_err(|err| format!("{}: {err}", overlay_path.display()))?;
        let mut overlay: Value = serde_json::from_str(&text)
            .map_err(|err| format!("{}: {err}", overlay_path.display()))?;
        let removed = overlay
            .get_mut("builds")
            .and_then(|v| v.as_object_mut())
            .map(|map| map.remove(build_id).is_some())
            .unwrap_or(false);
        if removed {
            util::write_json_atomic(&overlay_path, &overlay)?;
            self.reload_registry();
        }
        Ok(removed)
    }
}

fn seed_from_legacy() -> Settings {
    let mut settings = Settings::default();
    let legacy = model::config_home().join("larp").join("linux.env");
    let Ok(text) = fs::read_to_string(legacy) else {
        return settings;
    };
    let env = model::parse_env_text(&text);
    if let Some(value) = env.get("LARP_GAME_EXE") {
        if !value.trim().is_empty() {
            settings.game_path = value.clone();
        }
    }
    let mut values = model::BuildValues::default();
    if let Some(value) = env.get("PROTONPATH") {
        values.proton = value.clone();
    }
    let mut options = BTreeMap::new();
    for key in [
        "LARP_FRAME_RATE",
        "LARP_LINUX_GPU",
        "LARP_UPSCALER",
        "LARP_UPSCALER_SCALE",
    ] {
        if let Some(value) = env.get(key) {
            if !value.trim().is_empty() {
                options.insert(key.to_string(), Value::String(value.clone()));
            }
        }
    }
    if env
        .get("LARP_DISPLAY_MODE")
        .map(|value| value == "borderless")
        .unwrap_or(false)
    {
        options.insert("LARP_DISPLAY_MODE".to_string(), Value::Bool(true));
    }
    if env
        .get("LARP_WINE_NO_SPARSE")
        .map(|value| value == "0")
        .unwrap_or(false)
    {
        options.insert("LARP_WINE_NO_SPARSE".to_string(), Value::Bool(true));
    }
    if env
        .get("LARP_STALL_S")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
    {
        options.insert("LARP_STALL_S".to_string(), Value::Bool(true));
    }
    if env
        .get("MANGOHUD")
        .map(|value| value == "1")
        .unwrap_or(false)
    {
        settings.mangohud = true;
    }
    if let Some(value) = env.get("MANGOHUD_CONFIG") {
        if !value.trim().is_empty() {
            settings.mangohud_config = value.clone();
        }
    }
    if !options.is_empty() {
        values.options = options;
    }
    settings.builds.insert("larp".to_string(), values);
    settings
}

struct App {
    core: Core,
    ui: UiState,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ctx: egui::Context,
    lock: Option<File>,
    lock_path: PathBuf,
    portwatch_last_attempt: Option<Instant>,
}

impl App {
    fn new(
        core: Core,
        creation: &eframe::CreationContext<'_>,
        lock: File,
        lock_path: PathBuf,
        auto_launch: bool,
    ) -> Self {
        let ctx = creation.egui_ctx.clone();
        apply_style(&ctx);
        let (tx, rx) = mpsc::channel();
        let mut ui = UiState::new(&ctx);
        let portwatch_dir = core.data_dir.join("portwatch");
        ui.set_media_dir(portwatch_dir.join("media"));
        for warning in &core.warnings {
            ui.push_log(warning);
        }
        let mut app = Self {
            core,
            ui,
            tx,
            rx,
            ctx,
            lock: Some(lock),
            lock_path,
            portwatch_last_attempt: None,
        };
        app.ui.installed = portwatch::read_installed(&portwatch::installed_path(&portwatch_dir));
        app.refresh_meta();
        app.request_saves_info();
        app.refresh_portwatch(false);
        app.ui.pending_launch = auto_launch || app.core.settings.auto_launch;
        let names: Vec<String> = app
            .core
            .builds
            .iter()
            .filter(|build| build.visible_on_current_os(&app.core.values(&build.id)))
            .map(|build| {
                format!(
                    "{} {}",
                    build.name,
                    model::build_version(build, &app.core.values(&build.id))
                )
            })
            .collect();
        app.ui
            .push_log(format!("[launcher] Builds: {}", names.join(", ")));
        app.load_system_profile();
        app.check_lucid_update(false);
        app
    }

    fn refresh_meta(&mut self) {
        let Some(build) = self.core.active_build().cloned() else {
            self.ui.meta = None;
            return;
        };
        let values = self.core.values(&build.id);
        let path = model::build_path(&build, &values);
        let native = build.is_native();
        let run_missing = model::build_missing(&build, &values);
        let supports_install = if native {
            false
        } else {
            let linux = path.join(&build.linux_dir);
            fs::read_to_string(linux.join("setup.sh"))
                .map(|text| text.contains("--install-compiler"))
                .unwrap_or(false)
        };
        self.ui.meta = Some(BuildMeta {
            version: model::build_version(&build, &values),
            path: path.display().to_string(),
            run_missing,
            supports_install,
            has_update: build.has_update(),
            native,
        });
    }

    fn request_saves_info(&mut self) {
        if self.ui.saves_info_pending {
            return;
        }
        self.ui.saves_info_pending = true;
        let saves_dir = self.core.saves_dir();
        let backups_dir = self.core.backups_dir.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let info = saves::info(&saves_dir, &backups_dir);
            let _ = tx.send(Event::SavesInfo(info));
            ctx.request_repaint();
        });
    }

    fn portwatch_dir(&self) -> PathBuf {
        self.core.data_dir.join("portwatch")
    }

    fn refresh_portwatch(&mut self, force: bool) {
        if self.ui.portwatch_loading {
            return;
        }
        self.ui.portwatch_loading = true;
        self.portwatch_last_attempt = Some(Instant::now());
        if force {
            self.ui.status = "Refreshing PortWatch...".to_string();
        }
        let dir = self.portwatch_dir();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = portwatch::load(&dir, force);
            let _ = tx.send(Event::PortwatchLoaded(result));
            ctx.request_repaint();
        });
    }

    fn maybe_refresh_portwatch(&mut self) {
        if self.ui.portwatch_loading {
            return;
        }
        let stale = match &self.ui.portwatch {
            Some(snapshot) => util::now_epoch() - snapshot.fetched_at >= portwatch::TTL_SECS,
            None => true,
        };
        if !stale {
            return;
        }
        if let Some(last) = self.portwatch_last_attempt {
            if last.elapsed().as_secs() < 60 {
                return;
            }
        }
        self.refresh_portwatch(false);
    }

    /// Runs when the Servers page is opened (a fresh list is kept) or refreshed.
    fn load_servers(&mut self, force: bool) {
        if self.ui.servers.loading {
            return;
        }
        let fetch = force || !self.ui.servers.is_fresh();
        self.ui.servers.loading = fetch;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Event::ServersLoaded {
                installed: servers::installed(),
                list: fetch.then(servers::fetch),
            });
            ctx.request_repaint();
        });
    }

    /// AmericasM opens, connects and starts the game by itself.
    fn join_server(&mut self, id: &str) {
        let Some(link) = servers::join_link(id) else {
            return;
        };
        if self.ui.running {
            self.show_alert("Busy", "Stop the game before joining a server.");
            return;
        }
        if !servers::installed() {
            self.ui.servers.installed = Some(false);
            return;
        }
        match util::open_path(Path::new(&link)) {
            Ok(()) => self.ui.status = "Opening AmericasM...".to_string(),
            Err(err) => self.show_alert("Cannot open AmericasM", err),
        }
    }

    fn start_install(&mut self, mod_id: String, name: String, repo: String) {
        if self.ui.running {
            self.show_alert("Busy", "Stop the game before installing mods.");
            return;
        }
        if self.ui.installing_mod.is_some() {
            self.show_alert("Busy", "A mod download is already in progress.");
            return;
        }
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        let values = self.core.values(&build.id);
        let target = model::build_mods_dir(&build, &values);
        let prefer_linux = build.is_native() && !cfg!(windows);
        let dir = self.portwatch_dir();
        let build_id = build.id.clone();
        self.ui.installing_mod = Some(mod_id.clone());
        self.ui.status = format!("Downloading {name}...");
        self.ui
            .push_log(format!("[mods] Downloading {name} from {repo}"));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = portwatch::prepare_install_for(
                &dir,
                &mod_id,
                &name,
                &repo,
                &build_id,
                &target,
                prefer_linux,
            );
            let _ = tx.send(Event::ModPrepared(result));
            ctx.request_repaint();
        });
    }

    fn confirm_install(&mut self, target: String) {
        let Some(plan) = self.ui.install_plan.take() else {
            return;
        };
        let target = model::expand(&target);
        let installed_path = portwatch::installed_path(&self.portwatch_dir());
        self.ui.status = format!("Installing {}...", plan.name);
        self.ui.push_log(format!(
            "[mods] Installing {} {} into {}",
            plan.name,
            plan.tag,
            target.display()
        ));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = portwatch::apply_install(&plan, &target, &installed_path);
            let _ = tx.send(Event::ModInstalled(result));
            ctx.request_repaint();
        });
    }

    fn cancel_install(&mut self) {
        if let Some(plan) = self.ui.install_plan.take() {
            let _ = fs::remove_dir_all(&plan.staging);
        }
        self.ui.install_target.clear();
        self.ui.status = "Install cancelled".to_string();
    }

    fn uninstall_mod(&mut self, mod_id: String, build_id: String) {
        if self.ui.running {
            self.show_alert("Busy", "Stop the game before changing mods.");
            return;
        }
        let installed_path = portwatch::installed_path(&self.portwatch_dir());
        self.ui.status = "Removing mod files...".to_string();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = portwatch::uninstall(&installed_path, &mod_id, &build_id);
            let _ = tx.send(Event::ModUninstalled(result));
            ctx.request_repaint();
        });
    }

    fn show_alert(&mut self, title: &str, text: impl Into<String>) {
        self.ui.log_open = true;
        self.ui.alert = Some(Alert {
            title: title.to_string(),
            text: text.into(),
            action: None,
        });
    }

    fn start_drpc(&mut self) {
        if self.ui.drpc_stop.is_some() || !self.ui.game_running {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.ui.drpc_stop = Some(stop.clone());
        let build_name = self
            .core
            .active_build()
            .map(|build| build.name.clone())
            .unwrap_or_else(|| "GTA VI".to_string());
        let activity_pid = self.ui.pid.lock().unwrap().unwrap_or_else(std::process::id);
        self.ui
            .push_log("[drpc] Discord Rich Presence starting for active game");
        drpc::spawn(
            DRPC_CLIENT_ID.to_string(),
            "Grand Theft Auto VI".to_string(),
            build_name,
            activity_pid,
            self.tx.clone(),
            self.ctx.clone(),
            stop,
        );
    }

    fn stop_drpc(&mut self) {
        if let Some(stop) = self.ui.drpc_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.ui.drpc_active = false;
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Log(line) => self.ui.push_log(&line),
                Event::FirstFrame => {
                    self.ui.splash = false;
                    self.ui.splash_started = None;
                }
                Event::RunFinished(code) => {
                    let was_game = self.ui.game_running;
                    self.ui.running = false;
                    self.ui.game_running = false;
                    self.ui.splash = false;
                    self.ui.splash_started = None;
                    *self.ui.pid.lock().unwrap() = None;
                    if was_game {
                        self.stop_drpc();
                    }
                    self.ui.status = match code {
                        Some(0) => "Exited with code 0".to_string(),
                        Some(code) => {
                            self.ui.log_open = true;
                            format!("Exited with code {code}")
                        }
                        None => {
                            self.ui.log_open = true;
                            "Exited (terminated by a signal)".to_string()
                        }
                    };
                    self.refresh_meta();
                    if let Some(build) = self.core.active_build().cloned() {
                        self.core.sync_build_saves_after_run(&build);
                    }
                    self.ui.saves_info_pending = false;
                    self.request_saves_info();
                }
                Event::SavesInfo(info) => {
                    self.ui.saves_info = Some(info.render());
                    self.ui.saves_info_pending = false;
                }
                Event::UpdateChecked(result) => match result {
                    Ok(CheckOutcome::UpToDate(tag)) => {
                        self.ui.status = format!("Already up to date ({tag})");
                        self.ui
                            .push_log(format!("[updater] Already up to date ({tag})"));
                    }
                    Ok(CheckOutcome::Available(info)) => {
                        self.ui.status = "Update available".to_string();
                        self.ui
                            .push_log(format!("[updater] {} is available", info.tag));
                        self.ui.pending_update = Some(info);
                    }
                    Err(err) => {
                        self.ui.status = "Update check failed".to_string();
                        self.ui.push_log(format!("[updater] {err}"));
                        self.show_alert("Update check failed", err);
                    }
                },
                Event::UpdateApplied { build_id, result } => {
                    self.ui.updating_build = None;
                    match result {
                        Ok(tag) => {
                            self.core
                                .settings
                                .builds
                                .entry(build_id.clone())
                                .or_default()
                                .installed_tag = tag.clone();
                            let _ = self.core.save_settings();
                            if let Some(build) = self
                                .core
                                .builds
                                .iter()
                                .find(|build| build.id == build_id)
                                .cloned()
                            {
                                let values = self.core.values(&build.id);
                                if model::build_path(&build, &values).is_dir() {
                                    if let Err(err) = self.core.prepare_build_saves(&build) {
                                        self.ui.push_log(format!("[saves] {err}"));
                                    }
                                }
                            }
                            self.refresh_meta();
                            self.ui.status = format!("Updated to {tag}");
                            self.ui
                                .push_log(format!("[updater] Updated {build_id} to {tag}"));
                            self.show_alert("Update complete", format!("Updated to {tag}"));
                        }
                        Err(err) => {
                            self.ui.status = "Update failed".to_string();
                            self.ui.push_log(format!("[updater] {err}"));
                            self.show_alert("Update failed", err);
                        }
                    }
                }
                Event::BackupDone(result) => match result {
                    Ok(Some(path)) => {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        self.ui.push_log(format!("[saves] Backup {name}"));
                        self.ui.status = format!("Backup written to {}", path.display());
                        self.ui.saves_info_pending = false;
                        self.request_saves_info();
                    }
                    Ok(None) => self.ui.status = "Nothing to back up yet".to_string(),
                    Err(err) => {
                        self.ui.status = "Backup failed".to_string();
                        self.ui.push_log(format!("[saves] {err}"));
                        self.show_alert("Backup failed", err);
                    }
                },
                Event::RestoreDone(result) => match result {
                    Ok(safety) => {
                        if let Some(path) = safety {
                            let name = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            self.ui
                                .push_log(format!("[saves] Pre-restore backup {name}"));
                        }
                        self.ui.status = "Saves restored".to_string();
                        self.ui.push_log("[saves] Restore complete");
                        self.ui.saves_info_pending = false;
                        self.request_saves_info();
                    }
                    Err(err) => {
                        self.ui.status = "Restore failed".to_string();
                        self.ui.push_log(format!("[saves] {err}"));
                        self.show_alert("Restore failed", err);
                    }
                },
                Event::DrpcActive(active) => {
                    self.ui.drpc_active = active;
                }
                Event::PortwatchLoaded(result) => {
                    self.ui.portwatch_loading = false;
                    match result {
                        Ok(loaded) => {
                            if loaded.warning.is_none() && !loaded.from_cache {
                                self.ui.push_log(format!(
                                    "[portwatch] Updated: {} mods, {} builds",
                                    loaded.snapshot.mods.mods.len(),
                                    loaded.snapshot.community.builds.len()
                                ));
                            }
                            if let Some(warning) = loaded.warning {
                                self.ui.push_log(format!("[portwatch] {warning}"));
                                self.ui.portwatch_error = Some(warning);
                            } else {
                                self.ui.portwatch_error = None;
                            }
                            self.ui.portwatch = Some(loaded.snapshot);
                        }
                        Err(err) => {
                            self.ui.portwatch_error = Some(err.clone());
                            self.ui.push_log(format!("[portwatch] {err}"));
                            self.ui.log_open = true;
                        }
                    }
                }
                Event::ServersLoaded { installed, list } => {
                    self.ui.servers.installed = Some(installed);
                    if let Some(result) = list {
                        self.ui.servers.loading = false;
                        self.ui.servers.loaded(result);
                    }
                }
                Event::ModPrepared(result) => match result {
                    Ok(plan) => {
                        self.ui.installing_mod = None;
                        self.ui.status = format!("Ready to install {} {}", plan.name, plan.tag);
                        self.ui.install_target = plan.target.to_string_lossy().into_owned();
                        self.ui.install_plan = Some(plan);
                    }
                    Err(err) => {
                        self.ui.installing_mod = None;
                        self.ui.status = "Mod download failed".to_string();
                        self.ui.push_log(format!("[mods] {err}"));
                        self.show_alert("Mod download failed", err);
                    }
                },
                Event::ModInstalled(result) => match result {
                    Ok(entry) => {
                        let path = portwatch::installed_path(&self.portwatch_dir());
                        self.ui.installed = portwatch::read_installed(&path);
                        self.ui.install_target.clear();
                        self.ui.status = format!("Installed {} {}", entry.name, entry.tag);
                        self.ui.push_log(format!(
                            "[mods] Installed {} {} ({} files) into {}",
                            entry.name,
                            entry.tag,
                            entry.files.len(),
                            entry.target
                        ));
                    }
                    Err(err) => {
                        self.ui.status = "Mod install failed".to_string();
                        self.ui.push_log(format!("[mods] {err}"));
                        self.show_alert("Mod install failed", err);
                    }
                },
                Event::ModUninstalled(result) => match result {
                    Ok(removed) => {
                        let path = portwatch::installed_path(&self.portwatch_dir());
                        self.ui.installed = portwatch::read_installed(&path);
                        self.ui.status = format!("Removed {removed} mod files");
                        self.ui
                            .push_log(format!("[mods] Removed {removed} installed files"));
                    }
                    Err(err) => {
                        self.ui.status = "Uninstall failed".to_string();
                        self.ui.push_log(format!("[mods] {err}"));
                        self.show_alert("Uninstall failed", err);
                    }
                },
                Event::SelfUpdateChecked { manual, result } => match result {
                    Ok(Some(info)) => {
                        self.ui.push_log(format!(
                            "[updater] Lucid {} is available (installed {})",
                            info.tag, info.installed
                        ));
                        if !manual && self.core.settings.auto_update {
                            self.ui.status = format!("Auto-updating Lucid to {}...", info.tag);
                            self.apply_lucid_update(info);
                        } else {
                            self.ui.status = format!("Lucid {} is available", info.tag);
                            self.ui.pending_self_update = Some(info);
                        }
                    }
                    Ok(None) => {
                        let version = updater::self_version();
                        self.ui
                            .push_log(format!("[updater] Lucid {version} is up to date"));
                        if manual {
                            self.ui.status = "Lucid is up to date".to_string();
                            self.show_alert(
                                "Up to date",
                                format!("Lucid {version} is the newest release."),
                            );
                        }
                    }
                    Err(err) => {
                        self.ui
                            .push_log(format!("[updater] Lucid update check failed: {err}"));
                        if manual {
                            self.ui.status = "Update check failed".to_string();
                            self.show_alert("Update check failed", err);
                        }
                    }
                },
                Event::SelfUpdateApplied { tag, result } => {
                    self.ui.self_updating = false;
                    match result {
                        Ok(path) => {
                            self.ui.self_update_installed = Some(tag.clone());
                            self.ui.self_update_target = Some(path.clone());
                            self.ui.status = format!("Lucid {tag} installed; restart to apply");
                            self.ui.push_log(format!(
                                "[updater] Installed Lucid {tag} at {}",
                                path.display()
                            ));
                            self.ui.log_open = true;
                            self.ui.alert = Some(Alert {
                                title: "Lucid updated".to_string(),
                                text: format!(
                                    "Lucid {tag} was installed atomically. Restart now to use the new version."
                                ),
                                action: Some(("Restart now".to_string(), Action::RestartSelf)),
                            });
                        }
                        Err(err) => {
                            self.ui.status = "Lucid update failed".to_string();
                            self.ui
                                .push_log(format!("[updater] Lucid update failed: {err}"));
                            self.show_alert("Lucid update failed", err);
                        }
                    }
                }
                Event::SystemProfileLoaded(profile) => {
                    self.ui
                        .push_log(format!("[system] Detected {}", profile.summary_line()));
                    self.ui.system_profile = Some(profile);
                }
                Event::BuildDownloaded { build_id, result } => {
                    self.ui.downloading_build = None;
                    match result {
                        Ok(tag) => {
                            self.core
                                .settings
                                .builds
                                .entry(build_id.clone())
                                .or_default()
                                .installed_tag = tag.clone();
                            let _ = self.core.save_settings();
                            if let Some(build) = self
                                .core
                                .builds
                                .iter()
                                .find(|build| build.id == build_id)
                                .cloned()
                            {
                                let values = self.core.values(&build.id);
                                if model::build_path(&build, &values).is_dir() {
                                    if let Err(err) = self.core.prepare_build_saves(&build) {
                                        self.ui.push_log(format!("[saves] {err}"));
                                    }
                                }
                            }
                            self.refresh_meta();
                            let name = self
                                .core
                                .builds
                                .iter()
                                .find(|build| build.id == build_id)
                                .map(|build| build.name.clone())
                                .unwrap_or_else(|| build_id.clone());
                            let target = self
                                .core
                                .builds
                                .iter()
                                .find(|build| build.id == build_id)
                                .map(|build| {
                                    let values = self.core.values(&build.id);
                                    model::build_path(build, &values).display().to_string()
                                })
                                .unwrap_or_default();
                            self.ui.status = format!("Installed {name} {tag}");
                            self.ui
                                .push_log(format!("[download] Installed {name} {tag} in {target}"));
                        }
                        Err(err) => {
                            self.ui.status = "Build download failed".to_string();
                            self.ui.push_log(format!("[download] {err}"));
                            self.show_alert("Build download failed", err);
                        }
                    }
                }
                Event::InstallFinished { build_id, code } => {
                    self.ui.installing_build = None;
                    *self.ui.pid.lock().unwrap() = None;
                    self.refresh_meta();
                    let name = self
                        .core
                        .builds
                        .iter()
                        .find(|build| build.id == build_id)
                        .map(|build| build.name.clone())
                        .unwrap_or_else(|| build_id.clone());
                    let missing = self
                        .core
                        .builds
                        .iter()
                        .find(|build| build.id == build_id)
                        .map(|build| model::build_missing(build, &self.core.values(&build.id)))
                        .unwrap_or(true);
                    match (code, missing) {
                        (Some(0), false) => {
                            self.ui.status = format!("Installed {name}");
                            self.ui.push_log(format!("[install] Installed {name}"));
                        }
                        (Some(0), true) => {
                            let msg = format!(
                                "{name} installer exited 0, but the expected binary was not found."
                            );
                            self.ui.status = format!("{name} install incomplete");
                            self.ui.push_log(format!("[install] {msg}"));
                            self.show_alert("Install incomplete", msg);
                        }
                        (code, _) => {
                            let detail = match code {
                                Some(c) => format!("{name} installer exited with code {c}."),
                                None => format!("{name} installer was terminated by a signal."),
                            };
                            self.ui.status = format!("{name} install failed");
                            self.ui.push_log(format!("[install] {detail}"));
                            self.show_alert("Install failed", detail);
                        }
                    }
                }
                Event::BuildCommandUpdated { build_id, code } => {
                    self.ui.updating_build = None;
                    *self.ui.pid.lock().unwrap() = None;
                    self.refresh_meta();
                    let name = self
                        .core
                        .builds
                        .iter()
                        .find(|build| build.id == build_id)
                        .map(|build| build.name.clone())
                        .unwrap_or_else(|| build_id.clone());
                    let ver = self
                        .core
                        .builds
                        .iter()
                        .find(|build| build.id == build_id)
                        .map(|build| model::build_version(build, &self.core.values(&build.id)))
                        .unwrap_or_default();
                    match code {
                        Some(0) => {
                            let status = if ver.is_empty() {
                                format!("Updated {name}")
                            } else {
                                format!("Updated {name} ({ver})")
                            };
                            self.ui.status = status.clone();
                            self.ui.push_log(format!("[updater] {status}"));
                        }
                        code => {
                            let detail = match code {
                                Some(c) => format!("{name} updater exited with code {c}."),
                                None => format!("{name} updater was terminated by a signal."),
                            };
                            self.ui.status = format!("{name} update failed");
                            self.ui.push_log(format!("[updater] {detail}"));
                            self.show_alert("Update failed", detail);
                        }
                    }
                }
                Event::BuildDeleted {
                    build_id,
                    remove_entry,
                    result,
                } => {
                    self.ui.deleting_build = None;
                    let name = self
                        .core
                        .builds
                        .iter()
                        .find(|build| build.id == build_id)
                        .map(|build| build.name.clone())
                        .unwrap_or_else(|| build_id.clone());
                    match result {
                        Ok(paths) => {
                            if let Some(values) = self.core.settings.builds.get_mut(&build_id) {
                                values.installed_tag.clear();
                            }
                            if remove_entry {
                                if let Err(err) = self.core.remove_overlay_build(&build_id) {
                                    self.ui
                                        .push_log(format!("[launcher] Remove entry failed: {err}"));
                                } else {
                                    self.core.settings.builds.remove(&build_id);
                                }
                            }
                            let _ = self.core.save_settings();
                            self.refresh_meta();
                            let detail = if paths.is_empty() {
                                format!("Removed {name} entry")
                            } else {
                                let list = paths
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                format!("Deleted {name} ({list})")
                            };
                            self.ui.status = format!("Deleted {name}");
                            self.ui.push_log(format!("[launcher] {detail}"));
                        }
                        Err(err) => {
                            self.ui.status = format!("Delete {name} failed");
                            self.ui.push_log(format!("[launcher] Delete failed: {err}"));
                            self.show_alert("Delete failed", err);
                        }
                    }
                }
            }
        }
    }

    fn handle_action(&mut self, action: Action) {
        match action {
            Action::SwitchBuild(build_id) => {
                self.core.settings.current_build = build_id;
                let _ = self.core.save_settings();
                self.refresh_meta();
                self.prompt_download_if_missing();
                self.ui.saves_info_pending = false;
                self.request_saves_info();
            }
            Action::Launch => self.start_run(false),
            Action::DryRun => self.start_run(true),
            Action::Stop => self.stop_process(),
            Action::Save => self.save_now(),
            Action::CheckSetup => self.run_setup("--check"),
            Action::InstallCompiler => self.run_setup("--install-compiler"),
            Action::Update => self.check_updates(),
            Action::ApplyUpdate(info) => self.apply_update(info),
            Action::CheckSelfUpdate => self.check_lucid_update(true),
            Action::ApplySelfUpdate(info) => self.apply_lucid_update(info),
            Action::AutoUpdateToggled(enabled) => {
                self.core.settings.auto_update = enabled;
                let _ = self.core.save_settings();
            }
            Action::RestartSelf => self.restart_self(),
            Action::DownloadBuild { build_id } => self.download_build_by_id(&build_id),
            Action::InstallBuild { build_id } => self.install_build_by_id(&build_id),
            Action::DeleteBuild {
                build_id,
                remove_entry,
                delete_unshared,
            } => self.delete_build_by_id(&build_id, remove_entry, delete_unshared),
            Action::BackupNow => self.backup_now(),
            Action::RestorePrompt => self.restore_prompt(),
            Action::Restore(path) => self.restore_now(path),
            Action::OpenSaves => {
                if let Err(err) = util::open_path(&self.core.saves_dir()) {
                    self.show_alert("Cannot open folder", err);
                }
            }
            Action::OpenBuild => {
                if let Some(build) = self.core.active_build().cloned() {
                    let path = model::build_path(&build, &self.core.values(&build.id));
                    if let Err(err) = util::open_path(&path) {
                        self.show_alert("Cannot open folder", err);
                    }
                }
            }
            Action::BrowseGameExe => self.browse_game_exe(),
            Action::BrowseGameDir => self.browse_game_dir(),
            Action::BrowsePrefix => self.browse_prefix(),
            Action::BrowseSaves => self.browse_saves(),
            Action::BrowseProton => self.browse_proton(),
            Action::BrowseOption(key) => self.browse_option(&key),
            Action::DrpcToggled(enabled) => {
                self.core.settings.drpc = enabled;
                let _ = self.core.save_settings();
                if enabled {
                    if self.ui.game_running {
                        self.start_drpc();
                    }
                } else {
                    self.stop_drpc();
                }
            }
            Action::SkipLauncherToggled(skip) => {
                if let Some(build) = self.core.active_build().cloned() {
                    self.core
                        .settings
                        .builds
                        .entry(build.id)
                        .or_default()
                        .skip_launcher = skip;
                    let _ = self.core.save_settings();
                }
            }
            Action::AddBuildStart => self.add_build_start(),
            Action::AddBuildPickFolder => self.add_build_pick_folder(),
            Action::SuggestLauncher(url) => self.suggest_launcher_on_github(&url),
            Action::AddBuildConfirm {
                path,
                name,
                template,
            } => self.add_build_confirm(path, name, template),
            Action::OpenUrl(url) => {
                if let Err(err) = util::open_path(Path::new(&url)) {
                    self.show_alert("Cannot open link", err);
                }
            }
            Action::PortwatchRefresh => self.refresh_portwatch(true),
            Action::OpenServers => {
                self.ui.page = ui::Page::Servers;
                self.load_servers(false);
            }
            Action::ServersRefresh => self.load_servers(true),
            Action::JoinServer(id) => self.join_server(&id),
            Action::InstallMod { mod_id, name, repo } => self.start_install(mod_id, name, repo),
            Action::CancelInstall => self.cancel_install(),
            Action::ConfirmInstall { target } => self.confirm_install(target),
            Action::UninstallMod { mod_id, build_id } => self.uninstall_mod(mod_id, build_id),
        }
    }

    fn start_run(&mut self, dry: bool) {
        if self.ui.running {
            self.show_alert("Busy", "A process is already running.");
            return;
        }
        if self.ui.downloading_build.is_some() {
            self.show_alert("Busy", "Wait for the active download to finish.");
            return;
        }
        if self.ui.installing_build.is_some() {
            self.show_alert("Busy", "Wait for the current installation to finish.");
            return;
        }
        if self.ui.updating_build.is_some() {
            self.show_alert("Busy", "Wait for the current update to finish.");
            return;
        }
        if self.ui.deleting_build.is_some() {
            self.show_alert("Busy", "Wait for the current deletion to finish.");
            return;
        }
        let Some(build) = self.core.active_build().cloned() else {
            self.show_alert("No build", "No builds in the registry.");
            return;
        };
        let values = self.core.values(&build.id);
        let gui_launcher_cmd = if !dry && !values.skip_launcher {
            build.gui_launcher_command_for_os(&values, cfg!(windows))
        } else {
            None
        };
        let opening_gui_launcher = gui_launcher_cmd
            .as_ref()
            .and_then(|c| c.first())
            .map(|exe| Path::new(exe).is_file())
            .unwrap_or(false);

        if opening_gui_launcher {
            if !self.core.settings.game_path.trim().is_empty()
                && build.update.preserve.iter().any(|p| p == "game-dir.txt")
            {
                let build_dir = model::build_path(&build, &values);
                let game_dir_txt = build_dir.join("game-dir.txt");
                if build_dir.is_dir() && !game_dir_txt.exists() {
                    let game_dir = model::game_folder(&self.core.settings.game_path);
                    let _ = fs::write(&game_dir_txt, format!("{}\n", game_dir.display()));
                }
            }
        } else {
            let game = self.core.settings.game_path.trim().to_string();
            if game.is_empty() {
                self.show_alert(
                    "Missing game path",
                    format!("Select {GAME_EXE_NAME} or its folder first."),
                );
                return;
            }
            let program = model::build_program(&build, &values);
            if !program.is_file() {
                if build.download_available() {
                    self.ui.download_prompt = Some(build.id);
                    return;
                }
                if build.install_available() {
                    self.ui.install_prompt = Some(build.id);
                    return;
                }
                let message = if build.is_native() {
                    format!(
                        "{} does not exist.\n\nInstall the runtime or fix the command in {}.",
                        program.display(),
                        self.core.overlay_path().display()
                    )
                } else {
                    format!(
                        "{} does not exist.\n\nFix the path in {} or reinstall the build.",
                        program.display(),
                        self.core.overlay_path().display()
                    )
                };
                self.show_alert("Build not found", message);
                return;
            }
            if cfg!(windows) && !dry {
                if let Some(win_game_prog) = model::build_win_game_program(&build, &values) {
                    let build_dir = model::build_path(&build, &values);
                    let pack_missing = build_dir
                        .join("bin")
                        .join("tools")
                        .join("larp-pack.exe")
                        .is_file()
                        && !build_dir.join("bin").join("render.pack").is_file();
                    if !win_game_prog.is_file() || pack_missing {
                        self.show_alert(
                            "First-time setup required",
                            format!(
                                "{} must generate {} and bin\\render.pack from your game files once before direct launch.\n\nUncheck \"Skip built-in launcher\" on Overview and click Play once to complete first-time setup.",
                                build.name,
                                build.win_game_exe.replace('/', "\\")
                            ),
                        );
                        return;
                    }
                }
            }
        }
        let _ = self.core.save_settings();

        if !dry && !opening_gui_launcher && self.core.settings.backup_before_launch {
            match saves::snapshot(&self.core.saves_dir(), &self.core.backups_dir, &build.id) {
                Ok(Some(archive)) => {
                    let name = archive
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.ui.push_log(format!("[saves] Backup {name}"));
                    saves::prune(&self.core.backups_dir, self.core.settings.backup_keep);
                }
                Ok(None) => {}
                Err(err) => self.ui.push_log(format!("[saves] Backup failed: {err}")),
            }
        }

        if let Err(err) = self.core.prepare_build_saves(&build) {
            self.ui.push_log(format!("[saves] {err}"));
        }
        let env = self.core.environment(&build);
        let cmd = if opening_gui_launcher {
            gui_launcher_cmd.unwrap_or_default()
        } else if dry {
            self.core.dry_command(&build)
        } else {
            self.core.command(&build)
        };
        let is_game = !dry && !opening_gui_launcher;
        let direct_proton = build.uses_direct_proton(cfg!(windows));
        if direct_proton {
            if let Some(prefix) = env.get("WINEPREFIX") {
                if let Err(err) = fs::create_dir_all(prefix) {
                    self.show_alert(
                        "Prefix error",
                        format!("Could not create Proton prefix {prefix}: {err}"),
                    );
                    return;
                }
            }
            let has_runner = model::which_program("umu-run").is_some()
                || env
                    .get("PROTONPATH")
                    .map(|p| Path::new(p).join("proton").is_file())
                    .unwrap_or(false);
            if !has_runner {
                self.show_alert(
                    "Proton not found",
                    "Install umu-launcher or select a Steam Proton build under Runtime.",
                );
                return;
            }
        }
        let build_dir = model::build_path(&build, &values);
        let run_cwd = if (cfg!(windows) || direct_proton) && !build.is_native() && build_dir.is_dir() {
            Some(build_dir)
        } else {
            None
        };
        self.ui.push_log(format!("$ {}", util::shell_join(&cmd)));
        self.ui.status = if dry {
            "Dry run...".to_string()
        } else if opening_gui_launcher {
            format!("Opening {} launcher", build.name)
        } else {
            format!("Launching {}", build.name)
        };
        self.ui.running = true;
        self.ui.game_running = is_game;
        if is_game {
            self.ui.splash = true;
            self.ui.splash_started = Some(Instant::now());
        }
        if let Err(err) = spawn_process(
            cmd,
            env,
            run_cwd,
            is_game,
            self.tx.clone(),
            self.ctx.clone(),
            self.ui.pid.clone(),
            Event::RunFinished,
        ) {
            self.ui.running = false;
            self.ui.game_running = false;
            self.ui.splash = false;
            self.ui.splash_started = None;
            self.show_alert("Launch failed", err);
        } else if is_game && self.core.settings.drpc {
            self.start_drpc();
        }
        self.ui.saves_info_pending = false;
        self.request_saves_info();
    }

    fn run_setup(&mut self, flag: &str) {
        if self.ui.running {
            self.show_alert("Busy", "A process is already running.");
            return;
        }
        if self.ui.downloading_build.is_some() {
            self.show_alert("Busy", "Wait for the active download to finish.");
            return;
        }
        if self.ui.installing_build.is_some() {
            self.show_alert("Busy", "Wait for the current installation to finish.");
            return;
        }
        if self.ui.updating_build.is_some() {
            self.show_alert("Busy", "Wait for the current update to finish.");
            return;
        }
        if self.ui.deleting_build.is_some() {
            self.show_alert("Busy", "Wait for the current deletion to finish.");
            return;
        }
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        let values = self.core.values(&build.id);
        let build_dir = model::build_path(&build, &values);
        if build.uses_direct_proton(cfg!(windows)) {
            let exe = model::build_program(&build, &values);
            if !exe.is_file() {
                self.show_alert(
                    "Build not found",
                    format!("{} does not exist.", exe.display()),
                );
                return;
            }
            let env = self.core.environment(&build);
            if let Some(prefix) = env.get("WINEPREFIX") {
                let _ = fs::create_dir_all(prefix);
            }
            let runner = model::direct_proton_runner_argv(&values);
            let runner_cmd = util::shell_join(&runner);
            let exe_q = util::shell_quote(&exe.to_string_lossy());
            let setup_cmd = format!("{runner_cmd} {exe_q} get-dlss && {runner_cmd} {exe_q} get-fsr");
            self.ui.push_log(format!("$ {setup_cmd}"));
            self.ui.status = format!("Setting up {}...", build.name);
            self.ui.running = true;
            let argv = vec!["sh".to_string(), "-c".to_string(), setup_cmd];
            let cwd = if build_dir.is_dir() {
                build_dir
            } else {
                model::home_dir()
            };
            if let Err(err) = spawn_process(
                argv,
                env,
                Some(cwd),
                false,
                self.tx.clone(),
                self.ctx.clone(),
                self.ui.pid.clone(),
                Event::RunFinished,
            ) {
                self.ui.running = false;
                self.show_alert("Setup failed", err);
            }
            return;
        }
        if build.is_native() || cfg!(windows) {
            let raw_cmd = build.effective_setup_command();
            if raw_cmd.is_empty() {
                self.show_alert(
                    "No setup script",
                    format!("{} has no setup command configured.", build.name),
                );
                return;
            }
            #[cfg(windows)]
            let dir_sub = build_dir.to_string_lossy().replace('\'', "''");
            #[cfg(not(windows))]
            let dir_sub = build_dir.to_string_lossy().into_owned();
            let setup_cmd = raw_cmd.replace("{build_dir}", &dir_sub);
            self.ui.push_log(format!("$ {setup_cmd}"));
            self.ui.status = format!("Setting up {}...", build.name);
            self.ui.running = true;
            #[cfg(windows)]
            let argv = vec![
                "powershell.exe".to_string(),
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-Command".to_string(),
                setup_cmd,
            ];
            #[cfg(not(windows))]
            let argv = vec!["sh".to_string(), "-c".to_string(), setup_cmd];
            let cwd = if build_dir.is_dir() {
                build_dir
            } else {
                model::home_dir()
            };
            if let Err(err) = spawn_process(
                argv,
                BTreeMap::new(),
                Some(cwd),
                false,
                self.tx.clone(),
                self.ctx.clone(),
                self.ui.pid.clone(),
                Event::RunFinished,
            ) {
                self.ui.running = false;
                self.show_alert("Setup failed", err);
            }
            return;
        }
        let setup = model::build_linux_dir(&build, &values).join("setup.sh");
        if !setup.is_file() {
            self.show_alert(
                "Setup missing",
                format!("{} does not exist.", setup.display()),
            );
            return;
        }
        let env = self.core.environment(&build);
        let cmd = vec![setup.to_string_lossy().into_owned(), flag.to_string()];
        self.ui.push_log(format!("$ {}", util::shell_join(&cmd)));
        self.ui.status = format!("Running setup.sh {flag}");
        self.ui.running = true;
        if let Err(err) = spawn_run(
            cmd,
            env,
            false,
            self.tx.clone(),
            self.ctx.clone(),
            self.ui.pid.clone(),
        ) {
            self.ui.running = false;
            self.show_alert("Setup failed", err);
        }
    }

    fn stop_process(&mut self) {
        let pid = *self.ui.pid.lock().unwrap();
        if let Some(pid) = pid {
            #[cfg(unix)]
            {
                let result = unsafe { libc::killpg(pid as i32, libc::SIGTERM) };
                if result == 0 {
                    self.ui
                        .push_log("[launcher] Sent SIGTERM to the process group");
                } else {
                    let err = std::io::Error::last_os_error();
                    self.ui.push_log(format!("[launcher] Stop failed: {err}"));
                }
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                match Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .creation_flags(0x0800_0000)
                    .status()
                {
                    Ok(status) if status.success() => {
                        self.ui.push_log("[launcher] Terminated process tree");
                    }
                    Ok(status) => {
                        self.ui
                            .push_log(format!("[launcher] Stop exited with {status}"));
                    }
                    Err(err) => {
                        self.ui.push_log(format!("[launcher] Stop failed: {err}"));
                    }
                }
            }
        }
    }

    fn save_now(&mut self) {
        match self.core.save_settings() {
            Ok(()) => {
                self.ui.status = format!("Saved {}", self.core.settings_path().display());
                self.ui.push_log(format!(
                    "[launcher] Settings saved to {}",
                    self.core.settings_path().display()
                ));
                self.ui.saves_info_pending = false;
                self.request_saves_info();
            }
            Err(err) => self.show_alert("Save failed", err),
        }
    }

    fn browse_game_exe(&mut self) {
        let current = model::expand(&self.core.settings.game_path);
        let start = if current.is_file() {
            current
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(model::home_dir)
        } else if current.is_dir() {
            current
        } else {
            model::home_dir()
        };
        if let Some(path) = util::pick_exe(&start) {
            self.core.settings.game_path = path;
            let _ = self.core.save_settings();
            self.ui.status = "Game path updated".to_string();
        }
    }

    fn browse_game_dir(&mut self) {
        let start = model::expand(&self.core.settings.game_path);
        let start = if start.is_dir() {
            start
        } else {
            model::home_dir()
        };
        if let Some(path) = util::pick_folder(&start) {
            self.core.settings.game_path = path;
            let _ = self.core.save_settings();
            self.ui.status = "Game path updated".to_string();
        }
    }

    fn browse_prefix(&mut self) {
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        let values = self.core.values(&build.id);
        let prefix = if values.prefix.trim().is_empty() {
            build.prefix_default
        } else {
            values.prefix
        };
        let start = model::expand(&prefix);
        let start = if start.is_dir() {
            start
        } else {
            model::home_dir()
        };
        if let Some(path) = util::pick_folder(&start) {
            self.core
                .settings
                .builds
                .entry(build.id)
                .or_default()
                .prefix = path;
            let _ = self.core.save_settings();
        }
    }

    fn browse_saves(&mut self) {
        let start = self.core.saves_dir();
        if let Some(path) = util::pick_folder(&start) {
            self.core.settings.saves_dir = path;
            let _ = self.core.save_settings();
            self.ui.saves_info_pending = false;
            self.request_saves_info();
        }
    }

    fn browse_proton(&mut self) {
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        if let Some(path) = util::pick_folder(&model::home_dir()) {
            self.core
                .settings
                .builds
                .entry(build.id)
                .or_default()
                .proton = path;
            let _ = self.core.save_settings();
        }
    }

    fn browse_option(&mut self, key: &str) {
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        let start = model::home_dir();
        if let Some(path) = util::pick_folder(&start) {
            self.core
                .settings
                .builds
                .entry(build.id)
                .or_default()
                .options
                .insert(key.to_string(), Value::String(path));
            let _ = self.core.save_settings();
        }
    }

    fn backup_now(&mut self) {
        let saves_dir = self.core.saves_dir();
        let backups_dir = self.core.backups_dir.clone();
        let build_id = self.core.settings.current_build.clone();
        let keep = self.core.settings.backup_keep;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.ui.status = "Backing up saves...".to_string();
        std::thread::spawn(move || {
            let result = saves::snapshot(&saves_dir, &backups_dir, &build_id).inspect(|archive| {
                if archive.is_some() {
                    saves::prune(&backups_dir, keep);
                }
            });
            let _ = tx.send(Event::BackupDone(result));
            ctx.request_repaint();
        });
    }

    fn restore_prompt(&mut self) {
        let entries = saves::list(&self.core.backups_dir);
        if entries.is_empty() {
            self.show_alert(
                "No backups",
                format!("No backups in {} yet.", self.core.backups_dir.display()),
            );
            return;
        }
        self.ui.restore_entries = entries;
        self.ui.restore_open = true;
    }

    fn restore_now(&mut self, path: PathBuf) {
        let saves_dir = self.core.saves_dir();
        let backups_dir = self.core.backups_dir.clone();
        let build_id = self.core.settings.current_build.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.ui.status = "Restoring saves...".to_string();
        std::thread::spawn(move || {
            let result = saves::restore(&path, &saves_dir, &backups_dir, &build_id);
            let _ = tx.send(Event::RestoreDone(result));
            ctx.request_repaint();
        });
    }

    fn prompt_download_if_missing(&mut self) {
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        if !build.download_available() {
            return;
        }
        let values = self.core.values(&build.id);
        if model::build_missing(&build, &values) {
            self.ui.download_prompt = Some(build.id);
        }
    }

    fn download_build_by_id(&mut self, build_id: &str) {
        if self.ui.running {
            self.show_alert("Busy", "Stop the game before downloading a build.");
            return;
        }
        if self.ui.downloading_build.is_some() {
            self.show_alert("Busy", "A build download is already in progress.");
            return;
        }
        if self.ui.installing_build.is_some() {
            self.show_alert("Busy", "An installation is already in progress.");
            return;
        }
        if self.ui.updating_build.is_some() {
            self.show_alert("Busy", "Wait for the current update to finish.");
            return;
        }
        let Some(build) = self
            .core
            .builds
            .iter()
            .find(|build| build.id == build_id)
            .cloned()
        else {
            self.show_alert(
                "Build missing",
                format!("No registry entry for {build_id}."),
            );
            return;
        };
        if !build.download_available() {
            self.show_alert(
                "No download source",
                format!("{} has no fresh-install source configured.", build.name),
            );
            return;
        }
        let values = self.core.values(&build.id);
        let target = model::build_path(&build, &values);
        let download_spec = build.download.clone();
        let repo = download_spec.repo.trim().to_string();
        let asset_glob = download_spec.effective_asset_glob().to_string();
        let name = build.name.clone();
        self.ui.download_prompt = None;
        self.ui.downloading_build = Some(build.id.clone());
        self.ui.status = format!("Downloading {name}...");
        self.ui.push_log(format!(
            "[download] {} from {} ({}) into {}",
            name,
            repo,
            asset_glob,
            target.display()
        ));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let build_id = build.id.clone();
        let exe_hint = build.exe_hint.clone();
        std::thread::spawn(move || {
            let result = updater::download_build_spec_with_exe(&download_spec, &exe_hint, &target);
            let _ = tx.send(Event::BuildDownloaded { build_id, result });
            ctx.request_repaint();
        });
    }

    fn install_build_by_id(&mut self, build_id: &str) {
        if self.ui.running {
            self.show_alert("Busy", "Stop the game before installing a build.");
            return;
        }
        if self.ui.downloading_build.is_some() {
            self.show_alert("Busy", "Wait for the active download to finish.");
            return;
        }
        if self.ui.installing_build.is_some() {
            self.show_alert("Busy", "An installation is already in progress.");
            return;
        }
        if self.ui.updating_build.is_some() {
            self.show_alert("Busy", "Wait for the current update to finish.");
            return;
        }
        let Some(build) = self
            .core
            .builds
            .iter()
            .find(|build| build.id == build_id)
            .cloned()
        else {
            self.show_alert(
                "Build missing",
                format!("No registry entry for {build_id}."),
            );
            return;
        };
        if !build.can_auto_install() {
            self.show_alert(
                "No installer",
                format!("{} has no automated installer configured.", build.name),
            );
            return;
        }
        let script = build.installer.trim().to_string();
        let name = build.name.clone();
        self.ui.install_prompt = None;
        self.ui.installing_build = Some(build.id.clone());
        self.ui.status = format!("Installing {name}...");
        self.ui
            .push_log(format!("[install] Running {name} installer"));
        let id = build.id.clone();
        if let Err(err) = spawn_process(
            vec!["sh".to_string(), "-c".to_string(), script],
            BTreeMap::new(),
            Some(model::home_dir()),
            false,
            self.tx.clone(),
            self.ctx.clone(),
            self.ui.pid.clone(),
            move |code| Event::InstallFinished { build_id: id, code },
        ) {
            self.ui.installing_build = None;
            self.ui.status = format!("{name} install failed");
            self.show_alert("Install failed", err);
        }
    }

    fn delete_build_by_id(&mut self, build_id: &str, remove_entry: bool, delete_unshared: bool) {
        if self.ui.running {
            self.show_alert("Busy", "Stop the game before deleting a build.");
            return;
        }
        if self.ui.downloading_build.is_some()
            || self.ui.installing_build.is_some()
            || self.ui.updating_build.is_some()
            || self.ui.deleting_build.is_some()
        {
            self.show_alert("Busy", "Wait for the current build operation to finish.");
            return;
        }
        let Some(build) = self
            .core
            .builds
            .iter()
            .find(|build| build.id == build_id)
            .cloned()
        else {
            self.show_alert(
                "Build missing",
                format!("No registry entry for {build_id}."),
            );
            return;
        };
        let values = self.core.values(&build.id);
        let target = model::build_path(&build, &values);
        let exists = fs::symlink_metadata(&target).is_ok();
        let home = model::home_dir();
        let saves_dir = self.core.saves_dir();
        let data_dir = self.core.data_dir.clone();
        let game_path = self.core.settings.game_path.clone();
        let extras = if delete_unshared {
            model::unshared_cleanup_paths(
                &build,
                &self.core.builds,
                &|id| self.core.values(id),
                &saves_dir,
                &data_dir,
                &home,
                &game_path,
                cfg!(windows),
            )
        } else {
            Vec::new()
        };
        if !exists && extras.is_empty() && remove_entry {
            let _ = self.tx.send(Event::BuildDeleted {
                build_id: build.id,
                remove_entry,
                result: Ok(Vec::new()),
            });
            self.ctx.request_repaint();
            return;
        }
        let name = build.name.clone();
        let id = build.id.clone();
        self.ui.delete_prompt = None;
        self.ui.deleting_build = Some(id.clone());
        self.ui.status = format!("Deleting {name}...");
        self.ui.push_log(format!(
            "[launcher] Deleting {name} at {}",
            target.display()
        ));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let mut removed = Vec::new();
            let result = (|| -> Result<Vec<PathBuf>, String> {
                if exists {
                    removed.extend(model::delete_build_files(
                        &target, &home, &saves_dir, &game_path,
                    )?);
                }
                if !extras.is_empty() {
                    removed.extend(model::delete_build_extras(
                        &extras, &home, &saves_dir, &game_path,
                    )?);
                }
                Ok(removed)
            })();
            let _ = tx.send(Event::BuildDeleted {
                build_id: id,
                remove_entry,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn check_lucid_update(&mut self, manual: bool) {
        if self.ui.self_updating {
            if manual {
                self.show_alert("Busy", "A Lucid update is already downloading.");
            }
            return;
        }
        if !manual && self.ui.pending_self_update.is_some() {
            return;
        }
        if manual {
            self.ui.status = "Checking GitHub for Lucid updates...".to_string();
            self.ui
                .push_log("[updater] Checking GitHub for Lucid updates");
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = updater::check_self();
            let _ = tx.send(Event::SelfUpdateChecked { manual, result });
            ctx.request_repaint();
        });
    }

    fn load_system_profile(&self) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let profile = sysinfo::detect();
            let _ = tx.send(Event::SystemProfileLoaded(profile));
            ctx.request_repaint();
        });
    }

    fn apply_lucid_update(&mut self, info: updater::SelfUpdateInfo) {
        if self.ui.self_updating {
            self.show_alert("Busy", "A Lucid update is already downloading.");
            return;
        }
        self.ui.self_updating = true;
        self.ui.status = format!("Downloading Lucid {}...", info.tag);
        self.ui.push_log(format!(
            "[updater] Downloading Lucid {} ({})",
            info.tag,
            util::human_size(info.asset_size)
        ));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let tag = info.tag.clone();
        std::thread::spawn(move || {
            let result = updater::apply_self(&info);
            let _ = tx.send(Event::SelfUpdateApplied { tag, result });
            ctx.request_repaint();
        });
    }

    fn restart_self(&mut self) {
        let _ = self.core.save_settings();
        self.stop_drpc();
        let target = self
            .ui
            .self_update_target
            .clone()
            .or_else(|| std::env::current_exe().ok());
        let Some(exe) = target else {
            self.show_alert(
                "Restart failed",
                "Could not determine the path to the updated Lucid executable.",
            );
            return;
        };
        if !exe.is_file() {
            self.show_alert(
                "Restart failed",
                format!("{} does not exist.", exe.display()),
            );
            return;
        }
        // Release the single-instance lock before spawning so the new instance
        // does not fail with "Lucid is already running."
        self.lock.take();
        let mut command = Command::new(&exe);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        match command.spawn() {
            Ok(_) => {
                self.ui.status = "Restarting Lucid...".to_string();
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => {
                self.lock = acquire_lock(&self.lock_path);
                self.show_alert(
                    "Restart failed",
                    format!("Could not start {}: {err}", exe.display()),
                );
            }
        }
    }

    fn check_updates(&mut self) {
        let Some(build) = self.core.active_build().cloned() else {
            return;
        };
        let command = build.update.command.trim().to_string();
        if !command.is_empty() {
            if self.ui.running {
                self.show_alert("Busy", "Stop the running process before updating.");
                return;
            }
            if self.ui.downloading_build.is_some() {
                self.show_alert("Busy", "Wait for the active download to finish.");
                return;
            }
            if self.ui.installing_build.is_some() {
                self.show_alert("Busy", "Wait for the current installation to finish.");
                return;
            }
            if self.ui.updating_build.is_some() {
                self.show_alert("Busy", "An update is already in progress.");
                return;
            }
            let values = self.core.values(&build.id);
            if model::build_missing(&build, &values) {
                self.show_alert(
                    "Build not installed",
                    format!("Install {} before updating it.", build.name),
                );
                return;
            }
            let script = format!("export PATH=\"$HOME/.radicle/bin:$PATH\"; {command}");
            let name = build.name.clone();
            let id = build.id.clone();
            self.ui.updating_build = Some(id.clone());
            self.ui.log_open = true;
            self.ui.status = format!("Updating {name}...");
            self.ui
                .push_log(format!("[updater] Running {name} updater"));
            if let Err(err) = spawn_process(
                vec!["sh".to_string(), "-c".to_string(), script],
                BTreeMap::new(),
                Some(model::home_dir()),
                false,
                self.tx.clone(),
                self.ctx.clone(),
                self.ui.pid.clone(),
                move |code| Event::BuildCommandUpdated { build_id: id, code },
            ) {
                self.ui.updating_build = None;
                self.ui.status = format!("{name} update failed");
                self.show_alert("Update failed", err);
            }
            return;
        }
        let repo = build.update.repo.trim().to_string();
        if repo.is_empty() {
            self.show_alert(
                "No updater",
                format!("{} has no update source configured.", build.name),
            );
            return;
        }
        if self.ui.running {
            self.show_alert("Busy", "Stop the running process before updating.");
            return;
        }
        if self.ui.downloading_build.is_some()
            || self.ui.installing_build.is_some()
            || self.ui.updating_build.is_some()
            || self.ui.deleting_build.is_some()
        {
            self.show_alert("Busy", "Wait for the current build operation to finish.");
            return;
        }
        let values = self.core.values(&build.id);
        let installed = model::build_version(&build, &values);
        let asset_glob = build.update.effective_asset_glob().to_string();
        let build_id = build.id.clone();
        let build_name = build.name.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.ui.status = format!("Checking {repo}...");
        self.ui
            .push_log(format!("[updater] Checking {repo} for {asset_glob}"));
        std::thread::spawn(move || {
            let result = updater::check(&repo, &asset_glob).and_then(|found| {
                let Some((tag, asset)) = found else {
                    return Err(format!("No asset matching {asset_glob} in recent releases"));
                };
                if !updater::should_update(&installed, &tag) {
                    return Ok(CheckOutcome::UpToDate(tag));
                }
                Ok(CheckOutcome::Available(updater::UpdateInfo {
                    build_id,
                    build_name,
                    tag,
                    installed,
                    asset_name: asset.name,
                    asset_size: asset.size,
                    asset_url: asset.browser_download_url,
                }))
            });
            let _ = tx.send(Event::UpdateChecked(result));
            ctx.request_repaint();
        });
    }

    fn apply_update(&mut self, info: updater::UpdateInfo) {
        if self.ui.running
            || self.ui.downloading_build.is_some()
            || self.ui.installing_build.is_some()
            || self.ui.updating_build.is_some()
            || self.ui.deleting_build.is_some()
        {
            self.show_alert("Busy", "Wait for the current build operation to finish.");
            return;
        }
        let Some(build) = self
            .core
            .builds
            .iter()
            .find(|build| build.id == info.build_id)
            .cloned()
        else {
            self.show_alert(
                "Build missing",
                format!("No registry entry for {}.", info.build_id),
            );
            return;
        };
        let values = self.core.values(&build.id);
        let target = model::build_path(&build, &values);
        let preserve = build.update.preserve.clone();
        let clear_cache: Vec<PathBuf> = build
            .update
            .effective_clear_cache()
            .iter()
            .map(|path| model::expand(path))
            .collect();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let build_id = info.build_id.clone();
        let tag = info.tag.clone();
        self.ui.updating_build = Some(build_id.clone());
        self.ui.status = format!("Downloading {}...", info.asset_name);
        self.ui.push_log(format!(
            "[updater] Downloading {} ({})",
            info.asset_name,
            util::human_size(info.asset_size)
        ));
        let exe_hint = build.exe_hint.clone();
        std::thread::spawn(move || {
            let result = updater::apply_with_exe_name(
                &target,
                &info.asset_url,
                &exe_hint,
                &preserve,
                &clear_cache,
            )
            .map(|_| tag);
            let _ = tx.send(Event::UpdateApplied { build_id, result });
            ctx.request_repaint();
        });
    }

    fn add_build_start(&mut self) {
        self.ui.add_build = Some(ui::AddBuildDraft::empty());
    }

    fn add_build_pick_folder(&mut self) {
        let Some(folder) = util::pick_folder(&model::home_dir()) else {
            return;
        };
        let path = PathBuf::from(&folder);
        let template = detect_template(&path);
        let supported = self
            .core
            .builds
            .iter()
            .find(|b| b.id == template && b.supported_on_current_os())
            .cloned();
        let Some(matched) = supported else {
            let supported_names: Vec<&str> = self
                .core
                .builds
                .iter()
                .filter(|b| b.supported_on_current_os())
                .map(|b| b.name.as_str())
                .collect();
            self.show_alert(
                "Unsupported launcher",
                format!(
                    "{folder} does not match a supported launcher ({}). Use \"Suggest on GitHub\" to request support for it.",
                    supported_names.join(", ")
                ),
            );
            return;
        };
        let mut vals = self.core.values(&matched.id);
        vals.path = folder.clone();
        let expected_program = model::build_program(&matched, &vals);
        if !expected_program.is_file() {
            let expected = if cfg!(windows) {
                if matched.exe_hint.trim().is_empty() {
                    "larp.exe".to_string()
                } else {
                    matched.exe_hint.trim().replace('/', "\\")
                }
            } else if matched.is_native() {
                expected_program
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "launcher binary".to_string())
            } else {
                "linux/run.sh".to_string()
            };
            self.show_alert(
                "Not a complete build",
                format!("Detected {}, but {expected} was not found in {folder}.", matched.name),
            );
            return;
        }
        let mut draft = ui::AddBuildDraft::empty();
        draft.path = path;
        draft.name = matched.name;
        draft.template = matched.id;
        self.ui.add_build = Some(draft);
    }

    fn suggest_launcher_on_github(&mut self, input: &str) {
        let issue_url = suggest_launcher_issue_url(input);
        self.ui.status = "Opening GitHub issue...".to_string();
        self.ui
            .push_log(format!("[add] Opening launcher suggestion: {issue_url}"));
        if let Err(err) = util::open_path(Path::new(&issue_url)) {
            self.show_alert("Cannot open link", err);
        }
    }

    fn add_build_confirm(&mut self, path: PathBuf, name: String, template: String) {
        let template = template.trim().to_string();
        if template.is_empty() {
            self.show_alert(
                "Unsupported launcher",
                "Only supported launchers can be added from a folder. Use \"Suggest on GitHub\" to request a new one.",
            );
            return;
        }
        let Some(base_entry) = model::entry_template(DEFAULT_REGISTRY, &template) else {
            self.show_alert(
                "Unsupported launcher",
                format!("{template} is not in the supported launcher list."),
            );
            return;
        };

        // If the built-in entry is not already installed on disk (or points at
        // the same folder), configure it directly instead of creating a duplicate.
        if let Some(existing) = self.core.builds.iter().find(|b| b.id == template).cloned() {
            let existing_vals = self.core.values(&existing.id);
            let same_path = model::build_path(&existing, &existing_vals) == path;
            if model::build_missing(&existing, &existing_vals) || same_path {
                self.core
                    .settings
                    .builds
                    .entry(template.clone())
                    .or_default()
                    .path = path.to_string_lossy().into_owned();
                self.core
                    .settings
                    .hide_legacy_builds
                    .retain(|id| id != &template);
                self.core.settings.current_build = template.clone();
                let _ = self.core.save_settings();
                if let Err(err) = self.core.prepare_build_saves(&existing) {
                    self.ui.push_log(format!("[saves] {err}"));
                }
                self.refresh_meta();
                self.ui.page = ui::Page::Build;
                self.ui.status = format!("Linked {} at {}", existing.name, path.display());
                self.ui.push_log(format!(
                    "[launcher] Linked {} at {}",
                    existing.name,
                    path.display()
                ));
                return;
            }
        }

        let name = if name.trim().is_empty() {
            "Build".to_string()
        } else {
            name.trim().to_string()
        };
        let base = slug(&name);
        let mut build_id = base.clone();
        let mut suffix = 2;
        while self.core.builds.iter().any(|build| build.id == build_id) {
            build_id = format!("{base}-{suffix}");
            suffix += 1;
        }

        let mut entry = base_entry;
        entry["id"] = Value::String(build_id.clone());
        entry["name"] = Value::String(name);
        entry["path"] = Value::String(path.to_string_lossy().into_owned());
        entry["order"] = json!((self.core.builds.len() as i64) * 10 + 100);
        if entry
            .get("exe_hint")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
        {
            if let Some(hint) = detect_exe_hint(&path) {
                entry["exe_hint"] = Value::String(hint);
            }
        }

        let overlay_path = self.core.overlay_path();
        let mut overlay = fs::read_to_string(&overlay_path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or_else(|| json!({"builds": {}}));
        if !overlay
            .get("builds")
            .map(|value| value.is_object())
            .unwrap_or(false)
        {
            overlay["builds"] = json!({});
        }
        if let Some(builds) = overlay
            .get_mut("builds")
            .and_then(|value| value.as_object_mut())
        {
            builds.insert(build_id.clone(), entry);
        }
        if let Err(err) = util::write_json_atomic(&overlay_path, &overlay) {
            self.show_alert("Cannot add build", err);
            return;
        }

        let warnings = self.core.reload_registry();
        for warning in warnings {
            self.ui.push_log(&warning);
        }
        self.core.settings.current_build = build_id.clone();
        let _ = self.core.save_settings();
        if let Some(added) = self.core.builds.iter().find(|b| b.id == build_id).cloned() {
            if let Err(err) = self.core.prepare_build_saves(&added) {
                self.ui.push_log(format!("[saves] {err}"));
            }
        }
        self.refresh_meta();
        self.ui.page = ui::Page::Build;
        self.ui.status = format!("Added build {build_id}");
        self.ui.push_log(format!(
            "[launcher] Added build {build_id} at {}",
            path.display()
        ));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.maybe_refresh_portwatch();
        self.ui.media.pump(ctx);
        ui::draw(ctx, &mut self.core, &mut self.ui);
        let actions = std::mem::take(&mut self.ui.actions);
        for action in actions {
            self.handle_action(action);
        }
        if self.ui.pending_launch {
            self.ui.pending_launch = false;
            self.handle_action(Action::Launch);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.core.save_settings();
        self.stop_drpc();
        let pid = *self.ui.pid.lock().unwrap();
        if let Some(pid) = pid {
            #[cfg(unix)]
            unsafe {
                libc::killpg(pid as i32, libc::SIGTERM);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .creation_flags(0x0800_0000)
                    .status();
            }
        }
    }
}

fn read_first_font(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

fn install_fonts(ctx: &egui::Context) {
    #[cfg(windows)]
    let (sans, semibold, bold, mono, mono_bold) = (
        read_first_font(&[r"C:\Windows\Fonts\segoeui.ttf"]),
        read_first_font(&[
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
        ]),
        read_first_font(&[r"C:\Windows\Fonts\segoeuib.ttf"]),
        read_first_font(&[r"C:\Windows\Fonts\consola.ttf"]),
        read_first_font(&[r"C:\Windows\Fonts\consolab.ttf"]),
    );
    #[cfg(not(windows))]
    let (sans, semibold, bold, mono, mono_bold) = (
        read_first_font(&[
            "/usr/share/fonts/TTF/FiraSans-Regular.ttf",
            "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ]),
        read_first_font(&[
            "/usr/share/fonts/TTF/FiraSans-SemiBold.ttf",
            "/usr/share/fonts/TTF/FiraSans-Medium.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        ]),
        read_first_font(&[
            "/usr/share/fonts/TTF/FiraSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        ]),
        read_first_font(&[
            "/usr/share/fonts/Adwaita/AdwaitaMono-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        ]),
        read_first_font(&[
            "/usr/share/fonts/Adwaita/AdwaitaMono-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf",
        ]),
    );
    if sans.is_none() && mono.is_none() {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = sans {
        fonts.font_data.insert(
            "ui-sans".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "ui-sans".to_owned());
        fonts
            .families
            .entry(egui::FontFamily::Name("ui-sans".into()))
            .or_default()
            .push("ui-sans".to_owned());
    }
    let prop_fallbacks: Vec<String> = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(bytes) = semibold {
        fonts.font_data.insert(
            "ui-semibold".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        let fam = fonts
            .families
            .entry(egui::FontFamily::Name("ui-semibold".into()))
            .or_default();
        fam.push("ui-semibold".to_owned());
        fam.extend(prop_fallbacks.iter().cloned());
    }
    if let Some(bytes) = bold {
        fonts.font_data.insert(
            "ui-bold".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        let fam = fonts
            .families
            .entry(egui::FontFamily::Name("ui-bold".into()))
            .or_default();
        fam.push("ui-bold".to_owned());
        fam.extend(prop_fallbacks);
    }
    if let Some(bytes) = mono {
        fonts.font_data.insert(
            "ui-mono".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "ui-mono".to_owned());
    }
    if let Some(bytes) = mono_bold {
        fonts.font_data.insert(
            "ui-mono-bold".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("ui-mono-bold".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn apply_style(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = ui::BG;
    visuals.window_fill = ui::SURFACE;
    visuals.extreme_bg_color = ui::TERMINAL_BG;
    visuals.faint_bg_color = ui::SURFACE;
    visuals.override_text_color = Some(ui::TEXT);
    visuals.widgets.inactive.bg_fill = ui::RAISED;
    visuals.widgets.inactive.weak_bg_fill = ui::RAISED;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, ui::HAIRLINE);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, ui::TEXT);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(ui::RADIUS_CONTROL);
    visuals.widgets.hovered.bg_fill = ui::SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = ui::SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, ui::CARD_BORDER);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, ui::TEXT);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(ui::RADIUS_CONTROL);
    visuals.widgets.active.bg_fill = ui::ACTIVE_BG;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, ui::ACCENT);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, ui::TEXT);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(ui::RADIUS_CONTROL);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, ui::MUTED);
    visuals.selection.bg_fill =
        Color32::from_rgba_unmultiplied(ui::ACCENT.r(), ui::ACCENT.g(), ui::ACCENT.b(), 64);
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, ui::ACCENT);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, ui::CARD_BORDER);
    visuals.window_corner_radius = egui::CornerRadius::same(ui::RADIUS_CARD);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.window_margin = egui::Margin::same(16);
        style.spacing.interact_size.y = 28.0;
        style.animation_time = 0.14;
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(13.5, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(13.0, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::new(12.0, egui::FontFamily::Monospace),
        );
    });
}

fn spawn_run(
    cmd: Vec<String>,
    env: BTreeMap<String, String>,
    watch_first_frame: bool,
    tx: Sender<Event>,
    ctx: egui::Context,
    pid_slot: Arc<std::sync::Mutex<Option<u32>>>,
) -> Result<(), String> {
    spawn_process(
        cmd,
        env,
        None,
        watch_first_frame,
        tx,
        ctx,
        pid_slot,
        Event::RunFinished,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_process<F>(
    cmd: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    watch_first_frame: bool,
    tx: Sender<Event>,
    ctx: egui::Context,
    pid_slot: Arc<std::sync::Mutex<Option<u32>>>,
    on_finish: F,
) -> Result<(), String>
where
    F: FnOnce(Option<i32>) -> Event + Send + 'static,
{
    if cmd.is_empty() {
        return Err("empty command".to_string());
    }
    let program = cmd[0].clone();
    let path = PathBuf::from(&program);
    #[cfg(unix)]
    if program.ends_with(".sh") {
        if let Ok(metadata) = fs::metadata(&path) {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode();
            if mode & 0o111 == 0 {
                let mut permissions = metadata.permissions();
                permissions.set_mode(mode | 0o755);
                let _ = fs::set_permissions(&path, permissions);
            }
        }
    }

    let work_dir = cwd.unwrap_or_else(|| path.parent().unwrap_or(Path::new(".")).to_path_buf());
    let mut command = Command::new(&program);
    command
        .args(&cmd[1..])
        .current_dir(work_dir)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }

    let mut child = command
        .spawn()
        .map_err(|err| format!("spawn {program}: {err}"))?;
    let pid = child.id();
    *pid_slot.lock().unwrap() = Some(pid);

    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(spawn_reader(
            stdout,
            watch_first_frame,
            tx.clone(),
            ctx.clone(),
        ));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(spawn_reader(
            stderr,
            watch_first_frame,
            tx.clone(),
            ctx.clone(),
        ));
    }

    let tx = tx.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let status = child.wait();
        for reader in readers {
            let _ = reader.join();
        }
        *pid_slot.lock().unwrap() = None;
        let code = status.ok().and_then(|status| status.code());
        let _ = tx.send(on_finish(code));
        ctx.request_repaint();
    });
    Ok(())
}

fn spawn_reader<R: Read + Send + 'static>(
    pipe: R,
    watch_first_frame: bool,
    tx: Sender<Event>,
    ctx: egui::Context,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buffer);
                    let line = text.trim_end_matches(['\n', '\r']);
                    if watch_first_frame && line.contains(FIRST_FRAME_MARKER) {
                        let _ = tx.send(Event::FirstFrame);
                    }
                    let _ = tx.send(Event::Log(line.to_string()));
                    ctx.request_repaint();
                }
                Err(_) => break,
            }
        }
    })
}

fn slug(name: &str) -> String {
    let mut result = String::new();
    let mut last_dash = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            result.push(c);
            last_dash = false;
        } else if !last_dash {
            result.push('-');
            last_dash = true;
        }
    }
    let trimmed = result.trim_matches('-');
    if trimmed.is_empty() {
        "build".to_string()
    } else {
        trimmed.to_string()
    }
}

fn detect_exe_hint(path: &Path) -> Option<String> {
    for preferred in [
        "bin/hustler.exe",
        "bin/larp.exe",
        "larp.exe",
        "vodka-continued.exe",
        "tequila.exe",
        "vodka.exe",
        "kovak.exe",
        "darner.exe",
        "suspect-native.exe",
        "native/coroq-engine.exe",
    ] {
        if path.join(preferred).is_file() {
            return Some(preferred.to_string());
        }
    }
    for (subdir, prefix) in [(path.to_path_buf(), ""), (path.join("bin"), "bin/")] {
        let Ok(read_dir) = fs::read_dir(&subdir) else {
            continue;
        };
        let mut exes: Vec<String> = read_dir
            .flatten()
            .filter_map(|entry| {
                let p = entry.path();
                if !p.is_file() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_lowercase();
                if lower.ends_with(".exe") && !lower.contains("launcher") {
                    Some(format!("{prefix}{name}"))
                } else {
                    None
                }
            })
            .collect();
        exes.sort();
        if let Some(first) = exes.into_iter().next() {
            return Some(first);
        }
    }
    None
}

fn detect_template(path: &Path) -> String {
    if path.join("pengvin").is_file() {
        return "pengvin".to_string();
    }
    let mut names = Vec::new();
    for dir in [path.to_path_buf(), path.join("bin")] {
        if let Ok(read_dir) = fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.ends_with(".exe") {
                    names.push(name);
                }
            }
        }
    }
    let path_lower = path.to_string_lossy().to_lowercase();
    if names.iter().any(|name| name.contains("darner")) {
        return "darner".to_string();
    }
    if names.iter().any(|name| name.contains("suspect")) {
        return "suspect".to_string();
    }
    if names.iter().any(|name| name.contains("coroq"))
        || path.join("native").join("coroq-engine.exe").is_file()
    {
        return "coroq".to_string();
    }
    if names.iter().any(|name| name.contains("hustler"))
        || (names.iter().any(|name| name.contains("larpsandwich"))
            && (path.join("bin").join("hustler_game.dll").is_file()
                || path.join("bin").join("tools").join("larp-pack.exe").is_file()
                || path_lower.contains("native")))
    {
        return "larp-sandwich-native".to_string();
    }
    if names.iter().any(|name| name.contains("kovak")) {
        return "kovak".to_string();
    }
    if names.iter().any(|name| name.contains("tequila")) {
        return "tequila".to_string();
    }
    if names.iter().any(|name| name.contains("vodka-continued")) {
        return "vodka-continued".to_string();
    }
    if names.iter().any(|name| name.contains("vodka")) {
        if path_lower.contains("rdna") {
            return "vodka-rdna".to_string();
        }
        return "vodka-continued".to_string();
    }
    if names.iter().any(|name| name.contains("larp")) {
        if path_lower.contains("more-better") || path_lower.contains("larpmorebetter") {
            return "larp-more-better".to_string();
        }
        if path_lower.contains("amd") {
            return "larp-amd".to_string();
        }
        return "larp".to_string();
    }
    String::new()
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn suggest_launcher_issue_url(input: &str) -> String {
    let trimmed = input.trim();
    let label = parse_github_repo(trimmed).unwrap_or_else(|| trimmed.to_string());
    let title = if label.is_empty() {
        "Add launcher support".to_string()
    } else {
        format!("Add launcher support: {label}")
    };
    let body = format!(
        "Repository / link: {}\nPlatform: {}\n\nPlease consider adding support for this launcher in Lucid.",
        if trimmed.is_empty() { "(paste link here)" } else { trimmed },
        std::env::consts::OS
    );
    format!(
        "https://github.com/{}/issues/new?title={}&body={}",
        updater::SELF_REPO,
        percent_encode(&title),
        percent_encode(&body)
    )
}

fn parse_github_repo(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = trimmed
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("git@github.com:")
        .trim_start_matches("ssh://git@github.com/");
    let rest = rest.strip_prefix("github.com/").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

#[cfg(unix)]
fn acquire_lock(path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .ok()?;
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        Some(file)
    } else {
        None
    }
}

#[cfg(windows)]
fn acquire_lock(path: &Path) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .ok()
}

fn window_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../icon.png"))
        .ok()?
        .to_rgba8();
    Some(egui::IconData {
        rgba: image.clone().into_raw(),
        width: image.width(),
        height: image.height(),
    })
}

fn print_help() {
    println!("{APP_NAME}");
    println!();
    println!("Usage: lucid [--launch] [--print-env [build-id]]");
    println!();
    println!("  --launch             start the current build after the window opens");
    println!("  --print-env [id]     print the resolved command and environment and exit");
    println!("  -h, --help           show this help");
}

fn print_env(requested: Option<String>) {
    let core = Core::new();
    let build_id = requested.unwrap_or_else(|| core.settings.current_build.clone());
    let Some(build) = core.builds.iter().find(|build| build.id == build_id) else {
        eprintln!(
            "unknown build {build_id}; known: {}",
            core.builds
                .iter()
                .map(|build| build.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        return;
    };
    let values = core.values(&build.id);
    println!("build: {}", build.id);
    println!("name: {}", build.name);
    println!("version: {}", model::build_version(build, &values));
    println!("path: {}", model::build_path(build, &values).display());
    println!("run: {}", model::build_program(build, &values).display());
    println!("cmd: {}", util::shell_join(&core.command(build)));
    println!("env:");
    for (key, value) in core.environment(build) {
        println!("  {key}={}", util::shell_quote(&value));
    }
}

fn main() {
    updater::cleanup_old_self_binary();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return;
    }
    if let Some(position) = args.iter().position(|arg| arg == "--print-env") {
        let id = args
            .get(position + 1)
            .filter(|arg| !arg.starts_with("--"))
            .cloned();
        print_env(id);
        return;
    }

    let auto_launch = args.iter().any(|arg| arg == "--launch");
    let config_dir = model::config_home().join("vi-launcher");
    if let Err(err) = fs::create_dir_all(&config_dir) {
        util::notify_error(APP_NAME, &format!("{}: {err}", config_dir.display()));
        return;
    }
    let lock_path = config_dir.join("launcher.lock");
    let Some(lock) = acquire_lock(&lock_path) else {
        util::notify_error(APP_NAME, &format!("{APP_NAME} is already running."));
        return;
    };

    let core = Core::new();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1120.0, 840.0])
        .with_min_inner_size([780.0, 620.0])
        .with_title(APP_NAME)
        .with_app_id("lucid");
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |creation| {
            Ok(Box::new(App::new(
                core,
                creation,
                lock,
                lock_path,
                auto_launch,
            )))
        }),
    );
    if let Err(err) = result {
        eprintln!("lucid: {err}");
        util::notify_error(APP_NAME, &format!("Failed to start {APP_NAME}: {err}"));
    }
}

#[cfg(test)]
mod tests;
