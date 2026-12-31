//! Build registry and the small amount of logic that every fork shares.
//!
//! Everything build-specific is data: an entry in `builds.default.json` plus
//! optional overrides in `~/.config/vi-launcher/builds.json`. This module only
//! knows the conventions of the Linux wrappers (`run.sh`, `LARP_*` variables,
//! Proton or Wine) and turns a build entry plus the user's choices into an
//! environment and a command line.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub fn home_dir() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from("/"),
    }
}

#[cfg(windows)]
pub fn home_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }
    if let (Some(drive), Some(path)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
    {
        let mut combined = PathBuf::from(drive);
        combined.push(path);
        return combined;
    }
    PathBuf::from("C:\\")
}

#[cfg(unix)]
pub fn config_home() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => home_dir().join(".config"),
    }
}

#[cfg(windows)]
pub fn config_home() -> PathBuf {
    match std::env::var_os("APPDATA") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => home_dir().join("AppData").join("Roaming"),
    }
}

#[cfg(unix)]
pub fn data_home() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => home_dir().join(".local").join("share"),
    }
}

#[cfg(windows)]
pub fn data_home() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => home_dir().join("AppData").join("Local"),
    }
}

/// Expand `~`, `$VAR`, `${VAR}` and `%VAR%`.
pub fn expand(input: &str) -> PathBuf {
    let trimmed = input.trim();
    let expanded = expand_vars(trimmed);
    if expanded == "~" {
        return home_dir();
    }
    if let Some(rest) = expanded
        .strip_prefix("~/")
        .or_else(|| expanded.strip_prefix("~\\"))
    {
        return rest
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .fold(home_dir(), |acc, part| acc.join(part));
    }
    PathBuf::from(expanded)
}

fn expand_vars(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() {
            if chars[i + 1] == '{' {
                if let Some(end) = chars[i + 2..].iter().position(|c| *c == '}') {
                    let name: String = chars[i + 2..i + 2 + end].iter().collect();
                    if let Ok(value) = std::env::var(&name) {
                        out.push_str(&value);
                    }
                    i += 2 + end + 1;
                    continue;
                }
            } else if chars[i + 1].is_ascii_alphanumeric() || chars[i + 1] == '_' {
                let mut end = i + 1;
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                let name: String = chars[i + 1..end].iter().collect();
                if let Ok(value) = std::env::var(&name) {
                    out.push_str(&value);
                }
                i = end;
                continue;
            }
        } else if chars[i] == '%' && i + 1 < chars.len() {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '%') {
                if end > 0
                    && chars[i + 1..i + 1 + end]
                        .iter()
                        .all(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    let name: String = chars[i + 1..i + 1 + end].iter().collect();
                    if let Ok(value) = std::env::var(&name) {
                        out.push_str(&value);
                        i += 1 + end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn deep_merge(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base, overlay) => *base = overlay.clone(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Build {
    pub id: String,
    pub name: String,
    pub order: i64,
    pub path: String,
    /// Optional explicit mods folder (for example `~/.local/share/PengVIn/mods`
    /// when `path` points to a versioned `current` symlink).
    pub mods_dir: String,
    pub linux_dir: String,
    pub exe_hint: String,
    /// Native command template used instead of `<path>/<linux_dir>/run.sh`.
    /// Empty for wrapper builds. `{game}` expands to the game folder,
    /// `{game_exe}` to the selected game path and `{dry_run}` to `--dry-run`
    /// only on dry runs.
    pub command: String,
    /// Optional command template that opens the build's own GUI launcher
    /// (for example `pengvin gui`).
    pub launcher_command: String,
    /// Optional Windows GUI launcher executable relative to the build folder
    /// (for example `larp-launcher.exe` or `vodka-launcher.exe`).
    pub win_launcher_exe: String,
    /// Optional Windows AOT-compiled title executable relative to the build
    /// folder (for example `bin/larp.exe` generated on first run by
    /// `LarpSandwich.exe`), invoked directly without `run <game_exe> --execute`
    /// when `Skip built-in launcher` is enabled.
    pub win_game_exe: String,
    /// Save-data layout for Windows builds (and direct-Proton Linux builds):
    /// `""` passes Lucid's shared `saves_dir` directly, `"portable"` uses
    /// `<build_dir>/data`, and `"isolated"` uses `<saves_parent>/build-data/<id>`.
    /// For `"portable"` and `"isolated"`, only `<title_id>/{saves,storage,profiles}`
    /// are linked to Lucid's shared saves directory so per-build `settings.ini`
    /// stays isolated.
    pub data_mode: String,
    /// When true on Linux, launch `exe_hint` directly through `umu-run` or a
    /// local Steam Proton installation instead of `<linux_dir>/run.sh`.
    pub linux_proton: bool,
    pub env_prefix: String,
    pub prefix_default: String,
    /// Build id in the PortWatch VI community data, for mods and Lab stats.
    pub portwatch: String,
    /// Supported operating systems (`"linux"`, `"windows"`). Empty means all.
    pub platforms: Vec<String>,
    /// Hide from library, recommendations, and pickers unless already installed.
    pub hide_when_uninstalled: bool,
    pub env: BTreeMap<String, String>,
    pub options: Vec<BuildOption>,
    pub runner_env: Option<String>,
    pub runners: Vec<String>,
    pub download: DownloadSpec,
    pub update: UpdateSpec,
    /// Optional manual-install help for builds with no downloadable release
    /// (for example Radicle-hosted native runtimes). `install_url` opens in a
    /// browser and `install_hint` is shown in the install prompt.
    pub install_url: String,
    pub install_hint: String,
    /// Optional shell command Lucid runs to install the build itself. Runs
    /// supervised with live logs; `install_url`/`install_hint` are shown as a
    /// fallback before and after.
    pub installer: String,
    /// Optional shell command Lucid runs to set up native build dependencies
    /// (e.g. `pengvin setup` for patched RADV and upscalers).
    pub setup_command: String,
    /// Optional Windows command Lucid runs to install build runtimes
    /// (e.g. `scripts/get-runtimes.ps1` for D3D12 and FSR).
    pub win_setup_command: String,
    /// Optional local path override for the build icon.
    pub icon: String,
    pub version: VersionSpec,
}

impl Default for Build {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            order: 100,
            path: String::new(),
            mods_dir: String::new(),
            linux_dir: "linux".to_string(),
            exe_hint: String::new(),
            command: String::new(),
            launcher_command: String::new(),
            win_launcher_exe: String::new(),
            win_game_exe: String::new(),
            data_mode: String::new(),
            linux_proton: false,
            env_prefix: "LARP".to_string(),
            prefix_default: String::new(),
            portwatch: String::new(),
            platforms: Vec::new(),
            hide_when_uninstalled: false,
            env: BTreeMap::new(),
            options: Vec::new(),
            runner_env: None,
            runners: Vec::new(),
            download: DownloadSpec::default(),
            update: UpdateSpec::default(),
            install_url: String::new(),
            install_hint: String::new(),
            installer: String::new(),
            setup_command: String::new(),
            win_setup_command: String::new(),
            icon: String::new(),
            version: VersionSpec::default(),
        }
    }
}

impl Build {
    /// The environment prefix this fork uses for its data, game and log
    /// variables (`LARP_*` for larp and its forks, `KOVAK_*` for Kovak).
    pub fn env_prefix(&self) -> &str {
        let prefix = self.env_prefix.trim();
        if prefix.is_empty() {
            "LARP"
        } else {
            prefix
        }
    }

    /// Native builds carry their own command template instead of `run.sh`.
    pub fn is_native(&self) -> bool {
        !self.command.trim().is_empty()
    }

    /// True when the build runs its Windows executable directly under Proton on Linux.
    pub fn uses_direct_proton(&self, on_windows: bool) -> bool {
        !on_windows && !self.is_native() && self.linux_proton
    }

    /// True when the build supports the named OS (`"linux"`, `"windows"`).
    pub fn supported_on_os(&self, os: &str) -> bool {
        self.platforms.is_empty()
            || self
                .platforms
                .iter()
                .any(|platform| platform.eq_ignore_ascii_case(os))
    }

    /// True when the build runs on the current operating system.
    pub fn supported_on_current_os(&self) -> bool {
        self.supported_on_os(std::env::consts::OS)
    }

    /// True when the build runs on the current OS and is not retired/hidden
    /// while uninstalled.
    pub fn visible_on_current_os(&self, values: &BuildValues) -> bool {
        self.supported_on_current_os()
            && (!self.hide_when_uninstalled || !build_missing(self, values))
    }

    /// Platform-appropriate runtime setup command (`setup_command` on Unix,
    /// `win_setup_command` on Windows).
    pub fn effective_setup_command(&self) -> &str {
        #[cfg(windows)]
        {
            return self.win_setup_command.trim();
        }
        #[cfg(not(windows))]
        {
            self.setup_command.trim()
        }
    }

    /// True when the build ships its own GUI launcher on the current OS.
    pub fn has_gui_launcher(&self) -> bool {
        self.has_gui_launcher_for_os(cfg!(windows))
    }

    pub fn has_gui_launcher_for_os(&self, on_windows: bool) -> bool {
        if !self.launcher_command.trim().is_empty() {
            return true;
        }
        on_windows && !self.win_launcher_exe.trim().is_empty()
    }

    /// Resolve the command to open the build's own GUI launcher, if configured
    /// for the target OS.
    pub fn gui_launcher_command_for_os(
        &self,
        values: &BuildValues,
        on_windows: bool,
    ) -> Option<Vec<String>> {
        if !self.launcher_command.trim().is_empty() {
            let mut cmd = split_args_for_os(&self.launcher_command, on_windows);
            if let Some(first) = cmd.first_mut() {
                *first = expand(first).to_string_lossy().into_owned();
            }
            if !cmd.is_empty() {
                return Some(cmd);
            }
        }
        if on_windows && !self.win_launcher_exe.trim().is_empty() {
            let root = build_path(self, values);
            let exe = self
                .win_launcher_exe
                .trim()
                .split(['/', '\\'])
                .filter(|part| !part.is_empty())
                .fold(root, |acc, part| acc.join(part));
            return Some(vec![exe.to_string_lossy().into_owned()]);
        }
        None
    }

    /// True when the registry entry has a release source for fresh installs.
    pub fn download_available(&self) -> bool {
        !self.download.repo.trim().is_empty() && !self.download.effective_asset_glob().is_empty()
    }

    /// True when the build has manual-install guidance or an installer command
    /// instead of a release download.
    pub fn install_available(&self) -> bool {
        !self.install_url.trim().is_empty() || self.can_auto_install()
    }

    /// True when Lucid can run the build's own installer instead of only
    /// linking to the project page.
    pub fn can_auto_install(&self) -> bool {
        !self.installer.trim().is_empty()
    }

    /// True when the build has either a release repo updater or a native
    /// update command configured.
    pub fn has_update(&self) -> bool {
        !self.update.repo.trim().is_empty() || !self.update.command.trim().is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildOption {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// Supported operating systems (`"linux"`, `"windows"`). Empty means all.
    pub platforms: Vec<String>,
    pub values: Vec<String>,
    /// Optional display names for `values`, keyed by the stored value.
    pub value_labels: BTreeMap<String, String>,
    pub default: Value,
    pub on: String,
    pub off: String,
}

impl BuildOption {
    pub fn supported_on_os(&self, os: &str) -> bool {
        self.platforms.is_empty()
            || self
                .platforms
                .iter()
                .any(|platform| platform.eq_ignore_ascii_case(os))
    }

    pub fn supported_on_current_os(&self) -> bool {
        self.supported_on_os(std::env::consts::OS)
    }
}

impl Default for BuildOption {
    fn default() -> Self {
        Self {
            key: String::new(),
            label: String::new(),
            kind: "env-text".to_string(),
            platforms: Vec::new(),
            values: Vec::new(),
            value_labels: BTreeMap::new(),
            default: Value::Null,
            on: String::new(),
            off: String::new(),
        }
    }
}

pub fn option_choice_label(option: &BuildOption, value: &str) -> String {
    option
        .value_labels
        .get(value)
        .cloned()
        .unwrap_or_else(|| value.to_string())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSpec {
    pub repo: String,
    pub asset_glob: String,
    /// Optional Windows-specific asset glob; falls back to `asset_glob`.
    pub win_asset_glob: String,
    /// Optional native update command (run via `sh -c`) when the build
    /// updates itself instead of pulling a GitHub/Gitea release archive.
    pub command: String,
    pub preserve: Vec<String>,
    pub clear_cache: Vec<String>,
    /// Optional Windows-specific cache directories to clear on update.
    pub win_clear_cache: Vec<String>,
}

impl UpdateSpec {
    pub fn effective_asset_glob(&self) -> &str {
        self.effective_asset_glob_for_os(cfg!(windows))
    }

    pub fn effective_asset_glob_for_os(&self, on_windows: bool) -> &str {
        if on_windows && !self.win_asset_glob.trim().is_empty() {
            return self.win_asset_glob.trim();
        }
        self.asset_glob.trim()
    }

    pub fn effective_clear_cache(&self) -> &[String] {
        self.effective_clear_cache_for_os(cfg!(windows))
    }

    pub fn effective_clear_cache_for_os(&self, on_windows: bool) -> &[String] {
        if on_windows {
            &self.win_clear_cache
        } else {
            &self.clear_cache
        }
    }
}

/// Fresh-install source for a build that is not on disk yet.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadSpec {
    pub repo: String,
    pub asset_glob: String,
    /// Optional Windows-specific asset glob; falls back to `asset_glob`.
    pub win_asset_glob: String,
    /// Optional base release repository extracted first before overlaying
    /// `repo` (for forks like `vodka-rdna` that ship without base shaders).
    pub base_repo: String,
    pub base_asset_glob: String,
    /// Optional Gitea/GitHub contents API URL for `linux/` wrapper scripts when
    /// a release archive omits `linux/run.sh` (e.g. archived Windows builds).
    pub linux_wrapper_url: String,
}

impl DownloadSpec {
    pub fn effective_asset_glob(&self) -> &str {
        self.effective_asset_glob_for_os(cfg!(windows))
    }

    pub fn effective_asset_glob_for_os(&self, on_windows: bool) -> &str {
        if on_windows && !self.win_asset_glob.trim().is_empty() {
            return self.win_asset_glob.trim();
        }
        self.asset_glob.trim()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VersionSpec {
    pub file: String,
    pub regex: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildValues {
    /// Optional per-machine path override for a build.
    pub path: String,
    pub prefix: String,
    pub proton: String,
    pub runner: String,
    pub options: BTreeMap<String, Value>,
    pub extra_args: String,
    pub extra_env: String,
    /// Tag installed by the launcher's updater.
    pub installed_tag: String,
    /// Per-machine override for the PortWatch VI build id.
    pub portwatch_id: String,
    /// When true, Play launches the game directly instead of opening the
    /// build's own GUI launcher.
    pub skip_launcher: bool,
}

/// PortWatch build id for a build, preferring the per-machine override.
pub fn portwatch_id(build: &Build, values: &BuildValues) -> String {
    let override_id = values.portwatch_id.trim();
    if !override_id.is_empty() {
        return override_id.to_string();
    }
    build.portwatch.trim().to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub game_path: String,
    pub saves_dir: String,
    pub backup_keep: usize,
    pub backup_before_launch: bool,
    pub current_build: String,
    pub migrated: bool,
    pub hide_legacy_builds: Vec<String>,
    pub builds: BTreeMap<String, BuildValues>,
    pub drpc: bool,
    pub mangohud: bool,
    pub mangohud_config: String,
    pub auto_launch: bool,
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_path: String::new(),
            saves_dir: data_home()
                .join("vi-launcher")
                .join("saves")
                .to_string_lossy()
                .into_owned(),
            backup_keep: 15,
            backup_before_launch: true,
            current_build: String::new(),
            migrated: false,
            hide_legacy_builds: Vec::new(),
            builds: BTreeMap::new(),
            drpc: true,
            mangohud: true,
            mangohud_config: "fps,frametime".to_string(),
            auto_launch: false,
            auto_update: true,
        }
    }
}

pub struct RegistryLoad {
    pub builds: Vec<Build>,
    pub warnings: Vec<String>,
}

/// Load the compiled-in registry, merge the user's overlay, and deserialize.
pub fn load_registry(default_json: &str, overlay_path: &Path) -> RegistryLoad {
    let mut warnings = Vec::new();
    let mut root: Value = match serde_json::from_str(default_json) {
        Ok(value) => value,
        Err(err) => {
            warnings.push(format!("default registry is invalid: {err}"));
            Value::Object(Default::default())
        }
    };
    if !root.get("builds").map(|v| v.is_object()).unwrap_or(false) {
        root["builds"] = Value::Object(Default::default());
    }

    if overlay_path.is_file() {
        match std::fs::read_to_string(overlay_path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(overlay) => {
                    if let Some(overlay_builds) = overlay.get("builds").and_then(|v| v.as_object())
                    {
                        if let Some(builds) = root.get_mut("builds").and_then(|v| v.as_object_mut())
                        {
                            for (id, entry) in overlay_builds {
                                match builds.get_mut(id) {
                                    Some(existing) => deep_merge(existing, entry),
                                    None => {
                                        builds.insert(id.clone(), entry.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) => warnings.push(format!("{}: {err}", overlay_path.display())),
            },
            Err(err) => warnings.push(format!("{}: {err}", overlay_path.display())),
        }
    }

    let mut builds = Vec::new();
    if let Some(map) = root.get("builds").and_then(|v| v.as_object()) {
        for (id, entry) in map {
            if !entry.is_object() {
                warnings.push(format!("build {id}: entry is not an object"));
                continue;
            }
            let mut entry = entry.clone();
            entry["id"] = Value::String(id.clone());
            match serde_json::from_value::<Build>(entry) {
                Ok(mut build) => {
                    if build.name.trim().is_empty() {
                        build.name = id.clone();
                    }
                    builds.push(build);
                }
                Err(err) => warnings.push(format!("build {id}: {err}")),
            }
        }
    }
    builds.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    RegistryLoad { builds, warnings }
}

/// A copy of a registry entry, used as the template when adding a build.
pub fn entry_template(default_json: &str, id: &str) -> Option<Value> {
    let root: Value = serde_json::from_str(default_json).ok()?;
    root.get("builds")?.get(id).cloned()
}

pub fn build_path(build: &Build, values: &BuildValues) -> PathBuf {
    let chosen = if values.path.trim().is_empty() {
        build.path.trim()
    } else {
        values.path.trim()
    };
    expand(chosen)
}

pub fn build_linux_dir(build: &Build, values: &BuildValues) -> PathBuf {
    build_path(build, values).join(&build.linux_dir)
}

pub fn build_mods_dir(build: &Build, values: &BuildValues) -> PathBuf {
    let custom = build.mods_dir.trim();
    if !custom.is_empty() {
        expand(custom)
    } else {
        build_path(build, values).join("mods")
    }
}

/// The folder holding the title files, whether the selected game path is the
/// exe or its folder.
pub fn game_folder(game_path: &str) -> PathBuf {
    let path = expand(game_path);
    let is_exe = path.is_file()
        || path
            .extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
    if is_exe {
        path.parent().map(Path::to_path_buf).unwrap_or(path)
    } else {
        path
    }
}

pub fn build_win_game_program(build: &Build, values: &BuildValues) -> Option<PathBuf> {
    let exe = build.win_game_exe.trim();
    if exe.is_empty() {
        return None;
    }
    let root = build_path(build, values);
    let path = exe
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .fold(root, |acc, part| acc.join(part));
    Some(path)
}

pub fn effective_build_data_dir(
    build: &Build,
    values: &BuildValues,
    saves_dir: &Path,
    on_windows: bool,
) -> PathBuf {
    if on_windows || build.linux_proton {
        match build.data_mode.trim() {
            "portable" => {
                let root = build_path(build, values);
                if !root.as_os_str().is_empty() {
                    return root.join("data");
                }
            }
            "isolated" => {
                let base = saves_dir
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(saves_dir);
                return base.join("build-data").join(&build.id);
            }
            _ => {}
        }
    }
    saves_dir.to_path_buf()
}

pub fn build_program_for_os(build: &Build, values: &BuildValues, on_windows: bool) -> PathBuf {
    if build.is_native() {
        if let Some(first) = split_args(&build.command).first() {
            return expand(first);
        }
    }
    if on_windows || build.linux_proton {
        let exe = if build.exe_hint.trim().is_empty() {
            "larp.exe"
        } else {
            build.exe_hint.trim()
        };
        let root = build_path(build, values);
        let direct = exe
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .fold(root.clone(), |acc, part| acc.join(part));
        if direct.is_file() || exe.contains(['/', '\\']) {
            return direct;
        }
        let in_bin = root.join("bin").join(exe);
        if in_bin.is_file() {
            return in_bin;
        }
        return direct;
    }
    build_linux_dir(build, values).join("run.sh")
}

/// The program a launch starts: run.sh for wrapper builds on Linux, the target
/// .exe on Windows, or the first token of the native command template.
pub fn build_program(build: &Build, values: &BuildValues) -> PathBuf {
    build_program_for_os(build, values, cfg!(windows))
}

pub fn build_missing(build: &Build, values: &BuildValues) -> bool {
    !build_program(build, values).is_file()
}

fn normalize_for_compare(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut text = resolved.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!("//{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_string();
    }
    text = text.replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    #[cfg(windows)]
    {
        text = text.to_lowercase();
    }
    text
}

/// Validate that `build_dir` is safe to delete (not root, home, saves, game
/// folder, or an ancestor of any of them).
pub fn validate_delete_target(
    build_dir: &Path,
    home: &Path,
    saves_dir: &Path,
    game_path: &str,
) -> Result<(), String> {
    validate_delete_path(build_dir, home, saves_dir, game_path, false)
}

fn validate_delete_path(
    target_path: &Path,
    home: &Path,
    saves_dir: &Path,
    game_path: &str,
    allow_file: bool,
) -> Result<(), String> {
    if target_path.as_os_str().is_empty() {
        return Err("Build path is empty.".to_string());
    }
    if target_path.parent().is_none() {
        return Err(format!(
            "Refusing to delete root path {}",
            target_path.display()
        ));
    }
    let meta = std::fs::symlink_metadata(target_path)
        .map_err(|err| format!("{}: {err}", target_path.display()))?;
    if !allow_file && !meta.file_type().is_dir() && !meta.file_type().is_symlink() {
        return Err(format!(
            "Refusing to delete non-directory path {}",
            target_path.display()
        ));
    }
    let target = normalize_for_compare(target_path);
    let mut protected: Vec<(&str, PathBuf)> = vec![
        ("home directory", home.to_path_buf()),
        ("saves directory", saves_dir.to_path_buf()),
    ];
    let game_trimmed = game_path.trim();
    if !game_trimmed.is_empty() {
        protected.push(("game directory", game_folder(game_trimmed)));
    }
    for (label, guard_path) in protected {
        if guard_path.as_os_str().is_empty() {
            continue;
        }
        let guard = normalize_for_compare(&guard_path);
        if guard.is_empty() {
            continue;
        }
        if target == guard {
            return Err(format!(
                "Refusing to delete {label} ({}).",
                target_path.display()
            ));
        }
        let prefix = if target.ends_with('/') {
            target.clone()
        } else {
            format!("{target}/")
        };
        if guard.starts_with(&prefix) {
            return Err(format!(
                "Refusing to delete {} because it contains your {label} ({}).",
                target_path.display(),
                guard_path.display()
            ));
        }
    }
    Ok(())
}

/// Delete an installed build folder safely. If `build_dir` is a symlink (such
/// as PengVIn's `current -> versions/<hash>`), removes the symlink and the
/// version directory it points to when that target lives under `versions/`.
pub fn delete_build_files(
    build_dir: &Path,
    home: &Path,
    saves_dir: &Path,
    game_path: &str,
) -> Result<Vec<PathBuf>, String> {
    validate_delete_target(build_dir, home, saves_dir, game_path)?;
    let meta = std::fs::symlink_metadata(build_dir)
        .map_err(|err| format!("{}: {err}", build_dir.display()))?;
    let mut removed = Vec::new();
    if meta.file_type().is_symlink() {
        let symlink_target = std::fs::read_link(build_dir).ok().map(|raw| {
            if raw.is_absolute() {
                raw
            } else {
                build_dir.parent().unwrap_or(Path::new(".")).join(raw)
            }
        });
        #[cfg(windows)]
        let unlink_result = if build_dir.is_dir() {
            std::fs::remove_dir(build_dir)
        } else {
            std::fs::remove_file(build_dir)
        };
        #[cfg(not(windows))]
        let unlink_result = std::fs::remove_file(build_dir);
        unlink_result.map_err(|err| format!("remove {}: {err}", build_dir.display()))?;
        removed.push(build_dir.to_path_buf());
        if let Some(target) = symlink_target {
            let in_versions = target
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n == "versions")
                .unwrap_or(false);
            if in_versions
                && target.is_dir()
                && validate_delete_target(&target, home, saves_dir, game_path).is_ok()
            {
                std::fs::remove_dir_all(&target)
                    .map_err(|err| format!("remove {}: {err}", target.display()))?;
                removed.push(target);
            }
        }
    } else {
        crate::saves::unlink_junctions_under(build_dir);
        std::fs::remove_dir_all(build_dir)
            .map_err(|err| format!("remove {}: {err}", build_dir.display()))?;
        removed.push(build_dir.to_path_buf());
    }
    Ok(removed)
}

fn config_root_for_home(home: &Path) -> PathBuf {
    if home == home_dir() {
        config_home()
    } else {
        home.join(".config")
    }
}

fn linux_build_config_dir(build_id: &str, config_root: &Path) -> Option<PathBuf> {
    match build_id {
        "larp" | "larp-amd" => Some(config_root.join("larp")),
        "vodka" | "vodka-continued" | "vodka-rdna" => Some(config_root.join("vodka")),
        "pengvin" => Some(config_root.join("PengVIn")),
        _ => None,
    }
}

/// Collect existing caches, prefixes, isolated data directories, known Linux
/// config folders, and logs that belong exclusively to `build` (never referenced
/// by any other build, and never overlapping `home`, `saves_dir`, or `game_path`).
#[allow(clippy::too_many_arguments)]
pub fn unshared_cleanup_paths(
    build: &Build,
    builds: &[Build],
    values_for: &dyn Fn(&str) -> BuildValues,
    saves_dir: &Path,
    data_dir: &Path,
    home: &Path,
    game_path: &str,
    on_windows: bool,
) -> Vec<PathBuf> {
    use std::collections::BTreeSet;
    let config_root = config_root_for_home(home);
    let mut shared = BTreeSet::new();
    for other in builds {
        if other.id == build.id {
            continue;
        }
        let ovals = values_for(&other.id);
        let oprefix = if ovals.prefix.trim().is_empty() {
            other.prefix_default.trim()
        } else {
            ovals.prefix.trim()
        };
        if !on_windows && !oprefix.is_empty() {
            shared.insert(normalize_for_compare(&expand(oprefix)));
        }
        if !on_windows {
            if let Some(cfg_dir) = linux_build_config_dir(&other.id, &config_root) {
                shared.insert(normalize_for_compare(&cfg_dir));
            }
        }
        for cache in other.update.effective_clear_cache_for_os(on_windows) {
            shared.insert(normalize_for_compare(&expand(cache)));
        }
        if other.data_mode.trim() == "isolated" {
            let other_data = effective_build_data_dir(other, &ovals, saves_dir, on_windows);
            shared.insert(normalize_for_compare(&other_data));
        }
        let obuild_dir = build_path(other, &ovals);
        if !obuild_dir.as_os_str().is_empty() {
            shared.insert(normalize_for_compare(&obuild_dir));
        }
    }

    let values = values_for(&build.id);
    let build_dir = build_path(build, &values);
    let build_dir_norm = if build_dir.as_os_str().is_empty() {
        String::new()
    } else {
        normalize_for_compare(&build_dir)
    };
    let mut candidates = Vec::new();

    for cache in build.update.effective_clear_cache_for_os(on_windows) {
        candidates.push(expand(cache));
    }

    if build.data_mode.trim() == "isolated" {
        let isolated = effective_build_data_dir(build, &values, saves_dir, on_windows);
        if normalize_for_compare(&isolated) != normalize_for_compare(saves_dir) {
            candidates.push(isolated);
        }
    }

    if !on_windows {
        let prefix = if values.prefix.trim().is_empty() {
            build.prefix_default.trim()
        } else {
            values.prefix.trim()
        };
        if !prefix.is_empty() {
            candidates.push(expand(prefix));
        }
        if let Some(cfg_dir) = linux_build_config_dir(&build.id, &config_root) {
            candidates.push(cfg_dir);
        }
    }

    if on_windows {
        let local = data_home();
        match build.id.as_str() {
            "darner" => candidates.push(local.join("darner").join("cache-next")),
            "suspect" => candidates.push(local.join("suspect-native").join("cache-next")),
            "larp-more-better" => candidates.push(local.join("larp-more-better")),
            _ => {}
        }
    } else if build.id == "pengvin" {
        if let Some(root) = build_dir.parent() {
            for sub in ["build", "staging", "deps", "mods", "versions"] {
                candidates.push(root.join(sub));
            }
        }
    }

    candidates.push(data_dir.join("logs").join(format!("{}.log", build.id)));

    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for path in candidates {
        if std::fs::symlink_metadata(&path).is_err() {
            continue;
        }
        if validate_delete_path(&path, home, saves_dir, game_path, true).is_err() {
            continue;
        }
        let norm = normalize_for_compare(&path);
        // Skip paths already inside build_dir (removed with build_dir itself).
        if !build_dir_norm.is_empty()
            && (norm == build_dir_norm
                || norm.starts_with(&format!("{}/", build_dir_norm.trim_end_matches('/'))))
        {
            continue;
        }
        // Skip any path referenced by another build (or containing/inside it).
        let is_shared = shared.iter().any(|other| {
            norm == *other
                || norm.starts_with(&format!("{}/", other.trim_end_matches('/')))
                || other.starts_with(&format!("{}/", norm.trim_end_matches('/')))
        });
        if is_shared || !seen.insert(norm) {
            continue;
        }
        result.push(path);
    }
    result
}

/// Safely remove unshared cleanup files/folders returned by [`unshared_cleanup_paths`].
pub fn delete_build_extras(
    paths: &[PathBuf],
    home: &Path,
    saves_dir: &Path,
    game_path: &str,
) -> Result<Vec<PathBuf>, String> {
    let mut removed = Vec::new();
    for path in paths {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        validate_delete_path(path, home, saves_dir, game_path, true)?;
        if meta.file_type().is_symlink() {
            #[cfg(windows)]
            let res = if path.is_dir() {
                std::fs::remove_dir(path)
            } else {
                std::fs::remove_file(path)
            };
            #[cfg(not(windows))]
            let res = std::fs::remove_file(path);
            res.map_err(|err| format!("remove {}: {err}", path.display()))?;
        } else if meta.is_dir() {
            crate::saves::unlink_junctions_under(path);
            std::fs::remove_dir_all(path)
                .map_err(|err| format!("remove {}: {err}", path.display()))?;
        } else {
            std::fs::remove_file(path)
                .map_err(|err| format!("remove {}: {err}", path.display()))?;
        }
        removed.push(path.clone());
    }
    Ok(removed)
}

pub fn build_version(build: &Build, values: &BuildValues) -> String {
    let installed = values.installed_tag.trim();
    if !installed.is_empty() {
        return installed.to_string();
    }
    let spec = &build.version;
    if spec.file.trim().is_empty() {
        return String::new();
    }
    let root = build_path(build, values);
    let mut text = None;
    for candidate in spec.file.split('|') {
        let rel = candidate.trim();
        if rel.is_empty() {
            continue;
        }
        if let Ok(contents) = std::fs::read_to_string(root.join(rel)) {
            text = Some(contents);
            break;
        }
    }
    let Some(text) = text else {
        return String::new();
    };
    if !spec.regex.trim().is_empty() {
        if let Ok(regex) = regex::Regex::new(&spec.regex) {
            if let Some(caps) = regex.captures(&text) {
                if let Some(found) = caps.get(1).or_else(|| caps.get(0)) {
                    return found.as_str().to_string();
                }
            }
        }
    }
    text.lines().next().unwrap_or("").trim().to_string()
}

pub fn option_value(build: &Build, values: &BuildValues, option: &BuildOption) -> Value {
    let _ = build;
    match values.options.get(&option.key) {
        Some(value) => value.clone(),
        None => {
            if option.default.is_null() {
                Value::String(String::new())
            } else {
                option.default.clone()
            }
        }
    }
}

pub fn value_as_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn value_as_bool(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_i64().map(|n| n != 0).unwrap_or(true),
        Value::String(text) => {
            let text = text.trim();
            !text.is_empty() && text != "0" && !text.eq_ignore_ascii_case("false")
        }
        Value::Null => false,
        _ => true,
    }
}

fn expand_if_path(value: &str) -> String {
    if value.starts_with('~') || value.starts_with('$') || value.starts_with('/') {
        expand(value).to_string_lossy().into_owned()
    } else {
        value.to_string()
    }
}

/// The environment the wrapper or native binary needs, independent of the caller's shell.
pub fn build_environment(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    prefix: &str,
    proton: &str,
    saves_dir: &Path,
    log_path: &Path,
) -> BTreeMap<String, String> {
    build_environment_for_os(
        build,
        values,
        game_path,
        prefix,
        proton,
        saves_dir,
        log_path,
        cfg!(windows),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_environment_for_os(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    prefix: &str,
    proton: &str,
    saves_dir: &Path,
    log_path: &Path,
    on_windows: bool,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let target_os = if on_windows { "windows" } else { "linux" };

    for (key, value) in &build.env {
        if on_windows
            && (key.contains("_LINUX_")
                || key.starts_with("WINE")
                || key.starts_with("PROTON"))
        {
            continue;
        }
        env.insert(key.clone(), expand_if_path(value));
    }

    for option in &build.options {
        if !option.supported_on_os(target_os) {
            continue;
        }
        let value = option_value(build, values, option);
        let (key, text) = match option.kind.as_str() {
            "env-check" => {
                let chosen = if value_as_bool(&value) {
                    &option.on
                } else {
                    &option.off
                };
                (option.key.clone(), chosen.clone())
            }
            "env-combo" | "env-text" | "env-dir" => {
                let mut text = value_as_string(&value).trim().to_string();
                if option.kind == "env-dir" && !text.is_empty() {
                    text = expand(&text).to_string_lossy().into_owned();
                }
                (option.key.clone(), text)
            }
            _ => continue,
        };
        // Insert even when empty, then drop empty values at the end. That lets
        // an explicit default clear a fixed value from the registry.
        env.insert(key, text);
    }

    let saves_str = saves_dir.to_string_lossy().into_owned();
    let direct_proton = build.uses_direct_proton(on_windows);
    if on_windows {
        let win_data_dir = effective_build_data_dir(build, values, saves_dir, true);
        env.insert(
            format!("{}_DATA_DIR", build.env_prefix()),
            win_data_dir.to_string_lossy().into_owned(),
        );
        let resolved_game = resolve_windows_game_exe(game_path);
        env.insert(format!("{}_GAME_EXE", build.env_prefix()), resolved_game);
        if !game_path.trim().is_empty() {
            let game_dir_key = format!("{}_GAME_DIR", build.env_prefix());
            let has_game_dir = env
                .get(&game_dir_key)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false);
            if !has_game_dir {
                env.insert(
                    game_dir_key,
                    game_folder(game_path).to_string_lossy().into_owned(),
                );
            }
        }
    } else if direct_proton {
        let data_dir = effective_build_data_dir(build, values, saves_dir, false);
        env.insert(
            format!("{}_DATA_DIR", build.env_prefix()),
            to_wine_path(&data_dir),
        );
        let resolved_game = resolve_windows_game_exe(game_path);
        if !resolved_game.is_empty() {
            env.insert(
                format!("{}_GAME_EXE", build.env_prefix()),
                to_wine_path(Path::new(&resolved_game)),
            );
        }
        if !game_path.trim().is_empty() {
            let game_dir_key = format!("{}_GAME_DIR", build.env_prefix());
            let has_game_dir = env
                .get(&game_dir_key)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false);
            if !has_game_dir {
                env.insert(game_dir_key, to_wine_path(&game_folder(game_path)));
            }
        }
        let expanded_prefix = if !prefix.trim().is_empty() {
            Some(expand(prefix))
        } else {
            None
        };
        if let Some(ref pfx_path) = expanded_prefix {
            let pfx_str = pfx_path.to_string_lossy().into_owned();
            env.insert("WINEPREFIX".to_string(), pfx_str.clone());
            env.insert("STEAM_COMPAT_DATA_PATH".to_string(), pfx_str);
        }
        let chosen_proton = if !proton.trim().is_empty() {
            Some(expand(proton).to_string_lossy().into_owned())
        } else {
            preferred_proton(&detect_protons())
        };
        if let Some(proton_path) = chosen_proton {
            env.insert("PROTONPATH".to_string(), proton_path);
        }
        if !env.contains_key("STEAM_COMPAT_CLIENT_INSTALL_PATH") {
            for candidate in [
                home_dir().join(".local/share/Steam"),
                home_dir().join(".steam/root"),
            ] {
                if candidate.is_dir() {
                    env.insert(
                        "STEAM_COMPAT_CLIENT_INSTALL_PATH".to_string(),
                        candidate.to_string_lossy().into_owned(),
                    );
                    break;
                }
            }
        }
        let runtime_dir = build_path(build, values);
        if !runtime_dir.as_os_str().is_empty() {
            env.insert(
                "STEAM_COMPAT_INSTALL_PATH".to_string(),
                runtime_dir.to_string_lossy().into_owned(),
            );
        }
        env.entry("GAMEID".to_string())
            .or_insert_with(|| "umu-default".to_string());
        // Darner's driver shader cache is ~1.7 GB; NVIDIA drops caches over 1 GB unless raised.
        env.entry("__GL_SHADER_DISK_CACHE_SIZE".to_string())
            .or_insert_with(|| "4294967295".to_string());
    } else {
        env.insert(format!("{}_LINUX_DATA", build.env_prefix()), saves_str);
        env.insert(
            format!("{}_GAME_EXE", build.env_prefix()),
            game_path.to_string(),
        );
        env.insert(
            format!("{}_LINUX_LOG", build.env_prefix()),
            log_path.to_string_lossy().into_owned(),
        );
        if !prefix.trim().is_empty() {
            env.insert(
                "WINEPREFIX".to_string(),
                expand(prefix).to_string_lossy().into_owned(),
            );
        }
        if !proton.trim().is_empty() {
            env.insert(
                "PROTONPATH".to_string(),
                expand(proton).to_string_lossy().into_owned(),
            );
        }
        if let Some(runner_env) = build.runner_env.as_deref() {
            if !runner_env.trim().is_empty() && !build.runners.is_empty() {
                let runner = if values.runner.trim().is_empty() {
                    build.runners[0].clone()
                } else {
                    values.runner.clone()
                };
                env.insert(runner_env.to_string(), runner);
            }
        }
    }

    for (key, value) in parse_env_text(&values.extra_env) {
        env.insert(key, value);
    }

    // Builds keep optional runtimes either beside the root exe (VODKA, Kovak)
    // or under `bin/` (LARP, LARP-AMD, LarpMoreBetter). Expose them when
    // present so DLSS, Streamline, XeSS, FSR, MFG and replacement shaders load
    // automatically; an explicit non-empty value always wins.
    let runtime_root = build_path(build, values);
    if !runtime_root.as_os_str().is_empty() {
        let pfx = build.env_prefix();
        for (suffix, subdir, markers, points_to_file) in [
            (
                "FSR_PATH",
                "fsr",
                &["amd_fidelityfx_loader_dx12.dll"][..],
                false,
            ),
            (
                "DLSS_PATH",
                "dlss",
                &["nvngx_dlss.dll", "nvngx_dlssd.dll"][..],
                false,
            ),
            (
                "STREAMLINE_DIR",
                "streamline",
                &["sl.interposer.dll"][..],
                false,
            ),
            (
                "XESS_PATH",
                "xess",
                &["libxess.dll", "libxess_fg.dll"][..],
                false,
            ),
            ("MFG_UNLOCKER", "mfg", &["MFGUnlocker.dll"][..], true),
        ] {
            let var = format!("{pfx}_{suffix}");
            let has_value = env
                .get(&var)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false);
            if has_value {
                continue;
            }
            'roots: for candidate_root in [&runtime_root, &runtime_root.join("bin")] {
                let folder = candidate_root.join(subdir);
                for marker in markers {
                    if folder.join(marker).is_file() {
                        let target = if points_to_file {
                            folder.join(marker)
                        } else {
                            folder
                        };
                        env.insert(var, target.to_string_lossy().into_owned());
                        break 'roots;
                    }
                }
            }
        }
        let sr_var = format!("{pfx}_SHADER_REPLACE");
        let has_sr = env
            .get(&sr_var)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        if !has_sr {
            for candidate_root in [&runtime_root, &runtime_root.join("bin")] {
                let folder = candidate_root.join("shader-replace");
                if folder.is_dir() {
                    env.insert(sr_var, folder.to_string_lossy().into_owned());
                    break;
                }
            }
        }
    }

    // Reuse an existing LarpMoreBetter managed or portable shader cache when
    // launching bin/larp.exe directly so shaders do not recompile in the bare
    // default %LOCALAPPDATA%\larp\cache directory.
    if on_windows && build.id == "larp-more-better" {
        let has_cache_dir = env
            .get("LARP_CACHE_DIR")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        if !has_cache_dir {
            if let Some(cache_dir) = detect_lmb_cache_dir(&runtime_root, &data_home()) {
                env.insert(
                    "LARP_CACHE_DIR".to_string(),
                    cache_dir.to_string_lossy().into_owned(),
                );
            }
        }
    }

    if on_windows && build.id == "larp-sandwich-native" {
        let ls_settings = read_larp_sandwich_settings(&runtime_root);
        let has_cache_dir = env
            .get("LARP_CACHE_DIR")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        if !has_cache_dir {
            if let Some(cache_dir) = detect_larp_sandwich_cache_dir(&runtime_root) {
                env.insert(
                    "LARP_CACHE_DIR".to_string(),
                    cache_dir.to_string_lossy().into_owned(),
                );
            }
        }
        if let Some(settings) = &ls_settings {
            let has_console = env
                .get("LARP_CONSOLE")
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false);
            if !has_console {
                if let Some(console) = settings
                    .get("Console")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| *s == "series-x" || *s == "series-s")
                {
                    env.insert("LARP_CONSOLE".to_string(), console.to_string());
                }
            }
            let has_resolution = env
                .get("LARP_RESOLUTION")
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false);
            if !has_resolution {
                if let Some(resolution) = settings
                    .get("Resolution")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    env.insert("LARP_RESOLUTION".to_string(), resolution.to_string());
                }
            }
        }
        let has_mods_dir = env
            .get("LARP_MODS_DIR")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        if !has_mods_dir {
            let mods_dir = runtime_root.join("mods");
            if mods_dir.is_dir() {
                env.insert(
                    "LARP_MODS_DIR".to_string(),
                    mods_dir.to_string_lossy().into_owned(),
                );
            }
        }
    }

    if (on_windows || direct_proton) && (build.id == "darner" || build.id == "suspect") {
        let pfx = build.env_prefix();
        let cache_key = format!("{pfx}_CACHE_DIR");
        let app_dir = if build.id == "suspect" {
            "suspect-native"
        } else {
            "darner"
        };
        let has_cache_dir = env
            .get(&cache_key)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        if !has_cache_dir {
            let local_data = if direct_proton && !prefix.trim().is_empty() {
                expand(prefix).join("drive_c/users/steamuser/AppData/Local")
            } else {
                data_home()
            };
            if let Some(cache_dir) = detect_native_cache_dir(&runtime_root, &local_data, app_dir) {
                env.insert(cache_key, cache_dir.to_string_lossy().into_owned());
            }
        }
    }

    if direct_proton {
        let pfx = build.env_prefix();
        for suffix in [
            "FSR_PATH",
            "DLSS_PATH",
            "STREAMLINE_DIR",
            "XESS_PATH",
            "MFG_UNLOCKER",
            "SHADER_REPLACE",
            "CACHE_DIR",
        ] {
            let key = format!("{pfx}_{suffix}");
            if let Some(val) = env.get_mut(&key) {
                if val.starts_with('/') {
                    *val = to_wine_path(Path::new(val.as_str()));
                }
            }
        }
    }

    env.retain(|_, value| !value.is_empty());
    env
}

fn read_larp_sandwich_settings(build_root: &Path) -> Option<Value> {
    if build_root.as_os_str().is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(build_root.join("launcher-settings.json")).ok()?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str::<Value>(trimmed).ok()
}

pub fn detect_larp_sandwich_cache_dir(build_root: &Path) -> Option<PathBuf> {
    if build_root.as_os_str().is_empty() {
        return None;
    }
    if let Some(parsed) = read_larp_sandwich_settings(build_root) {
        if let Some(cache_dir) = parsed
            .get("CacheDir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(expand(cache_dir));
        }
    }
    Some(build_root.join("cache"))
}

#[cfg(test)]
pub fn detect_darner_cache_dir(build_root: &Path, local_data: &Path) -> Option<PathBuf> {
    detect_native_cache_dir(build_root, local_data, "darner")
}

pub fn detect_native_cache_dir(
    build_root: &Path,
    local_data: &Path,
    app_dir: &str,
) -> Option<PathBuf> {
    if !local_data.as_os_str().is_empty()
        && (local_data.join(app_dir).join("folders.txt").is_file()
            || local_data.join(app_dir).join("cache-next").is_dir())
    {
        return None;
    }
    if build_root.as_os_str().is_empty() {
        return None;
    }
    for rel in ["cache-next", "cache"] {
        let candidate = build_root.join(rel);
        let non_empty = candidate.is_dir()
            && std::fs::read_dir(&candidate)
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false);
        if non_empty {
            return Some(candidate);
        }
    }
    None
}

pub fn detect_lmb_cache_dir(build_root: &Path, local_data: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if !build_root.as_os_str().is_empty() {
        for rel in ["cache-v080-a", "cache-v07", "cache-v06", "cache"] {
            candidates.push(build_root.join(rel));
        }
    }
    if !local_data.as_os_str().is_empty() {
        for rel in [
            ["larp-more-better", "cache-v080-a"],
            ["larp-more-better", "cache-v07"],
            ["larp-more-better", "cache-v06"],
            ["larp-epoch3-frontier", "cache-v06"],
        ] {
            candidates.push(local_data.join(rel[0]).join(rel[1]));
        }
    }
    candidates.into_iter().find(|dir| {
        dir.is_dir()
            && std::fs::read_dir(dir)
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false)
    })
}

#[cfg(test)]
pub fn build_command(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    extra_args: &str,
) -> Vec<String> {
    build_command_mode(build, values, game_path, extra_args, "", false)
}

pub fn build_command_with_saves(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    extra_args: &str,
    saves_dir: &str,
) -> Vec<String> {
    build_command_mode(build, values, game_path, extra_args, saves_dir, false)
}

/// Command used by the Dry run action. Wrapper builds receive `--dry-run`
/// after run.sh; native builds substitute `{dry_run}` in their template.
#[cfg(test)]
pub fn build_dry_command(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    extra_args: &str,
) -> Vec<String> {
    build_command_mode(build, values, game_path, extra_args, "", true)
}

pub fn build_dry_command_with_saves(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    extra_args: &str,
    saves_dir: &str,
) -> Vec<String> {
    build_command_mode(build, values, game_path, extra_args, saves_dir, true)
}

fn native_command(build: &Build, game_path: &str, saves_dir: &str, dry: bool) -> Vec<String> {
    let game_exe = expand(game_path).to_string_lossy().into_owned();
    let game_dir = game_folder(game_path).to_string_lossy().into_owned();
    let mut had_dry = false;
    let mut cmd = Vec::new();
    for (index, token) in split_args(&build.command).into_iter().enumerate() {
        let mut token = token;
        if token.contains("{dry_run}") {
            had_dry = true;
            if !dry {
                continue;
            }
            token = token.replace("{dry_run}", "--dry-run");
        }
        let replaced = token
            .replace("{game_exe}", &game_exe)
            .replace("{game_dir}", &game_dir)
            .replace("{game}", &game_dir)
            .replace("{saves_dir}", saves_dir);
        if index == 0 {
            cmd.push(expand(&replaced).to_string_lossy().into_owned());
        } else {
            cmd.push(replaced);
        }
    }
    if dry && !had_dry {
        cmd.insert(1.min(cmd.len()), "--dry-run".to_string());
    }
    cmd
}

/// Convert a Linux absolute path to a Wine/Proton `Z:\...` path.
/// Leaves existing Windows drive paths (for example `C:\...`) untouched.
pub fn to_wine_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return raw.replace('/', "\\");
    }
    if raw.starts_with('/') {
        let converted = raw
            .trim_start_matches('/')
            .trim_end_matches('/')
            .replace('/', "\\");
        return format!("Z:\\{converted}");
    }
    raw.into_owned()
}

pub fn which_program(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        let executable = std::fs::metadata(&candidate)
            .map(|metadata| {
                if !metadata.is_file() {
                    return false;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    true
                }
            })
            .unwrap_or(false);
        if executable {
            return Some(candidate);
        }
    }
    None
}

pub fn detect_protons() -> Vec<String> {
    #[cfg(windows)]
    {
        return Vec::new();
    }
    #[cfg(not(windows))]
    {
        let home = home_dir();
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
}

/// Choose a default Proton install, preferring Proton Experimental, then
/// GE-Proton, then other Proton builds (avoiding stable Proton 11.0 when
/// another build is available, since Darner crashes on NVIDIA under 11.0-3).
pub fn preferred_proton(candidates: &[String]) -> Option<String> {
    let pick = |pred: &dyn Fn(&str) -> bool| {
        candidates
            .iter()
            .find(|path| {
                let name = Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                pred(&name)
            })
            .cloned()
    };
    pick(&|n| n.contains("experimental"))
        .or_else(|| pick(&|n| n.contains("ge-proton")))
        .or_else(|| pick(&|n| n.contains("cachyos")))
        .or_else(|| pick(&|n| !n.starts_with("proton 11.0")))
        .or_else(|| candidates.first().cloned())
}

pub fn direct_proton_runner_argv(values: &BuildValues) -> Vec<String> {
    if let Some(umu) = which_program("umu-run") {
        return vec![umu.to_string_lossy().into_owned()];
    }
    let proton_dir = if !values.proton.trim().is_empty() {
        Some(expand(&values.proton))
    } else {
        preferred_proton(&detect_protons()).map(PathBuf::from)
    };
    if let Some(dir) = proton_dir {
        return vec![
            dir.join("proton").to_string_lossy().into_owned(),
            "waitforexitandrun".to_string(),
        ];
    }
    vec!["umu-run".to_string()]
}

fn resolve_windows_game_exe(game_path: &str) -> String {
    let trimmed = game_path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let path = expand(trimmed);
    let is_exe = path.is_file()
        || path
            .extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
    if is_exe {
        return path.to_string_lossy().into_owned();
    }
    let nested = path.join("game").join("game_scarlett_master.exe");
    if nested.is_file() {
        return nested.to_string_lossy().into_owned();
    }
    path.join("game_scarlett_master.exe")
        .to_string_lossy()
        .into_owned()
}

fn build_command_mode(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    extra_args: &str,
    saves_dir: &str,
    dry: bool,
) -> Vec<String> {
    build_command_for_os(
        build,
        values,
        game_path,
        extra_args,
        saves_dir,
        dry,
        cfg!(windows),
    )
}

pub fn build_command_for_os(
    build: &Build,
    values: &BuildValues,
    game_path: &str,
    extra_args: &str,
    saves_dir: &str,
    dry: bool,
    on_windows: bool,
) -> Vec<String> {
    let native = build.is_native();
    let direct_proton = build.uses_direct_proton(on_windows);
    let direct_win_aot =
        !native && on_windows && !dry && build_win_game_program(build, values).is_some();
    let mut cmd = if native {
        native_command(build, game_path, saves_dir, dry)
    } else if direct_win_aot {
        vec![build_win_game_program(build, values)
            .unwrap()
            .to_string_lossy()
            .into_owned()]
    } else if on_windows {
        // Direct Windows CLI contract shared by larp.exe, vodka.exe and kovak.exe:
        // `<exe> run <game_exe> [--execute] [--console ...] [-- <title_args>]`
        // Omitting `--execute` performs the dry-run import-binding check.
        let mut command = vec![
            build_program_for_os(build, values, true)
                .to_string_lossy()
                .into_owned(),
            "run".to_string(),
            resolve_windows_game_exe(game_path),
        ];
        if !dry {
            command.push("--execute".to_string());
        }
        command
    } else if direct_proton {
        let exe = build_program_for_os(build, values, false)
            .to_string_lossy()
            .into_owned();
        let resolved_game = resolve_windows_game_exe(game_path);
        let wine_game = if resolved_game.is_empty() {
            String::new()
        } else {
            to_wine_path(Path::new(&resolved_game))
        };
        let mut command = direct_proton_runner_argv(values);
        command.push(exe);
        command.push("run".to_string());
        command.push(wine_game);
        if !dry {
            command.push("--execute".to_string());
        }
        command
    } else {
        let mut command = vec![
            build_linux_dir(build, values)
                .join("run.sh")
                .to_string_lossy()
                .into_owned(),
            game_path.to_string(),
            "--".to_string(),
        ];
        if dry {
            command.insert(1, "--dry-run".to_string());
        }
        command
    };
    let after_base = if native { 1 } else { cmd.len() };

    if native {
        for option in &build.options {
            if option.kind != "cli-set" {
                continue;
            }
            let value = value_as_string(&option_value(build, values, option))
                .trim()
                .to_string();
            if !value.is_empty() {
                cmd.push("--set".to_string());
                cmd.push(format!("{}={}", option.key, value));
            }
        }
        for option in &build.options {
            if option.kind != "cli-check" {
                continue;
            }
            let chosen = if value_as_bool(&option_value(build, values, option)) {
                &option.on
            } else {
                &option.off
            }
            .trim()
            .to_string();
            if !chosen.is_empty() {
                cmd.push("--set".to_string());
                cmd.push(format!("{}={}", option.key, chosen));
            }
        }
    } else {
        for option in &build.options {
            if option.kind != "arg-combo" {
                continue;
            }
            let value = value_as_string(&option_value(build, values, option))
                .trim()
                .to_string();
            if !value.is_empty() {
                cmd.push(option.key.clone());
                cmd.push(value);
            }
        }
    }
    cmd.extend(split_args_for_os(extra_args, on_windows));

    // Title arguments such as -skipToIIS belong after a second `--` so the
    // wrapper and the layer parse their own flags first. If extra_args already
    // carries that separator, append the flags to its title arguments instead.
    // AOT-compiled Windows title binaries take title arguments directly.
    let mut title_args = Vec::new();
    for option in &build.options {
        if option.kind != "arg-flag" {
            continue;
        }
        if value_as_bool(&option_value(build, values, option)) {
            title_args.extend(split_args(&option.key));
        }
    }
    if !title_args.is_empty() {
        if !direct_win_aot && !cmd[after_base..].iter().any(|arg| arg == "--") {
            cmd.push("--".to_string());
        }
        cmd.extend(title_args);
    }
    cmd
}

/// Small shell-like splitter for the free-form "extra args" field.
/// On Windows, backslashes are preserved as path separators except before `"`.
pub fn split_args(input: &str) -> Vec<String> {
    split_args_for_os(input, cfg!(windows))
}

pub fn split_args_for_os(input: &str, on_windows: bool) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if on_windows {
                        if chars.peek() == Some(&'"') {
                            current.push(chars.next().unwrap());
                        } else {
                            current.push(c);
                        }
                    } else if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else {
                    current.push(c);
                }
                has_token = true;
            }
            None => {
                if c.is_whitespace() {
                    if has_token {
                        args.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                } else if c == '\'' || c == '"' {
                    quote = Some(c);
                    has_token = true;
                } else if c == '\\' && !on_windows {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                    has_token = true;
                } else {
                    current.push(c);
                    has_token = true;
                }
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

pub fn parse_env_text(text: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut value = value.trim().to_string();
        if value.len() >= 2 {
            let first = value.chars().next().unwrap_or(' ');
            let last = value.chars().last().unwrap_or(' ');
            if first == last && (first == '"' || first == '\'') {
                value = value[1..value.len() - 1].to_string();
            }
        }
        env.insert(key.to_string(), value);
    }
    env
}
