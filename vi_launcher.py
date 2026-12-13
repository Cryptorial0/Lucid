#!/usr/bin/env python3
"""VI Launcher: one GUI for LARP, LARP-AMD, VODKA and future forks.

Builds are data, not code. Everything build-specific (install path, env vars,
options, update repository, preserved files, version marker) lives in
builds.default.json, merged with the user's ~/.config/vi-launcher/builds.json.
The launcher itself only knows the conventions shared by every fork of the
Linux scripts: run.sh, setup.sh, LARP_* environment variables, Proton or Wine.

Save files live in one shared directory. Every build is pointed at it through
LARP_LINUX_DATA, so switching builds never copies saves around. A timestamped
backup is taken before each launch and can be restored from the GUI.
"""

from __future__ import annotations

import fnmatch
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import urllib.request
import zipfile
from datetime import datetime
from pathlib import Path

from PySide6.QtCore import QLockFile, QProcess, Qt, QTimer, Signal
from PySide6.QtGui import QColor, QPainter, QPixmap
from PySide6.QtWidgets import (
    QApplication,
    QCheckBox,
    QComboBox,
    QFileDialog,
    QFormLayout,
    QGridLayout,
    QGroupBox,
    QHBoxLayout,
    QInputDialog,
    QLabel,
    QLineEdit,
    QMainWindow,
    QMessageBox,
    QPushButton,
    QTextEdit,
    QVBoxLayout,
    QWidget,
)

APP_NAME = "VI Launcher"
PROJECT_DIR = Path(__file__).resolve().parent
DEFAULT_REGISTRY = PROJECT_DIR / "builds.default.json"
DRPC_SCRIPT = PROJECT_DIR / "discord-rpc.py"
SPLASH_PATH = PROJECT_DIR / "splash.png"
BG_PATH = PROJECT_DIR / "launcher-bg.jpg"

CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "vi-launcher"
SETTINGS_PATH = CONFIG_DIR / "settings.json"
REGISTRY_PATH = CONFIG_DIR / "builds.json"

DATA_DIR = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share")) / "vi-launcher"
SAVES_DEFAULT = DATA_DIR / "saves"
BACKUP_DIR = DATA_DIR / "backups"
LOG_DIR = DATA_DIR / "logs"

# The first present means the title's window is up, so the splash can go.
FIRST_FRAME_MARKER = "swap chain: presenting to a window"
GAME_EXE_NAME = "game_scarlett_master.exe"

# Legacy per-build data directories imported into the shared saves root once.
LEGACY_DATA_DIRS = [
    Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share")) / "larp" / "data",
    Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share")) / "vodka" / "data",
]


# ---------------------------------------------------------------- file helpers


def expand_path(value: str | os.PathLike) -> Path:
    text = os.path.expandvars(os.path.expanduser(str(value)))
    return Path(text)


def read_json(path: Path, default):
    if not path.is_file():
        return default
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return default


def write_json(path: Path, data) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(data, indent=2, sort_keys=False) + "\n", encoding="utf-8")
    tmp.replace(path)


def deep_merge(base: dict, overlay: dict) -> dict:
    result = dict(base)
    for key, value in overlay.items():
        if isinstance(value, dict) and isinstance(result.get(key), dict):
            result[key] = deep_merge(result[key], value)
        else:
            result[key] = value
    return result


def load_registry() -> list[dict]:
    defaults = read_json(DEFAULT_REGISTRY, {}).get("builds", {})
    overlay = read_json(REGISTRY_PATH, {}).get("builds", {})
    builds: list[dict] = []
    for build_id, entry in defaults.items():
        merged = deep_merge(entry, overlay.get(build_id, {}))
        merged["id"] = build_id
        builds.append(merged)
    for build_id, entry in overlay.items():
        if build_id in defaults:
            continue
        merged = dict(entry)
        merged["id"] = build_id
        builds.append(merged)
    builds.sort(key=lambda b: (b.get("order", 100), b.get("name", b["id"]).lower()))
    return builds


def default_settings() -> dict:
    return {
        "game_path": "",
        "saves_dir": str(SAVES_DEFAULT),
        "backup_keep": 15,
        "backup_before_launch": True,
        "current_build": "",
        "migrated": False,
        "hide_legacy_builds": [],
        "builds": {},
    }


def load_settings() -> dict:
    settings = default_settings()
    stored = read_json(SETTINGS_PATH, {})
    if isinstance(stored, dict):
        settings.update(stored)
    if not isinstance(settings.get("builds"), dict):
        settings["builds"] = {}
    return settings


def human_size(num: float) -> str:
    for unit in ("B", "KB", "MB", "GB"):
        if abs(num) < 1024.0 or unit == "GB":
            return f"{num:.0f} {unit}" if unit == "B" else f"{num:.1f} {unit}"
        num /= 1024.0
    return f"{num:.1f} GB"


def dir_stats(path: Path) -> tuple[int, float]:
    """Total size and newest mtime under path, without following symlinks."""
    total = 0
    newest = 0.0
    if not path.is_dir():
        return 0, 0.0
    for root, _dirs, files in os.walk(path):
        for name in files:
            try:
                st = os.lstat(os.path.join(root, name))
            except OSError:
                continue
            total += st.st_size
            newest = max(newest, st.st_mtime)
    return total, newest


# ------------------------------------------------------------- build plumbing


def build_path(build: dict, values: dict) -> Path:
    return expand_path(values.get("path") or build.get("path", ""))


def build_linux_dir(build: dict, values: dict) -> Path:
    return build_path(build, values) / build.get("linux_dir", "linux")


def build_version(build: dict, values: dict) -> str:
    installed = str(values.get("installed_tag", "")).strip()
    if installed:
        return installed
    spec = build.get("version") or {}
    marker = spec.get("file")
    if not marker:
        return ""
    path = build_path(build, values) / marker
    if not path.is_file():
        return ""
    text = path.read_text(encoding="utf-8", errors="replace").strip()
    regex = spec.get("regex")
    if regex:
        match = re.search(regex, text)
        if match:
            return match.group(0)
    return text.splitlines()[0].strip() if text else ""


def option_value(build: dict, values: dict, option: dict):
    stored = (values.get("options") or {}).get(option["key"])
    if stored is None:
        return option.get("default", False if option["type"] == "env-check" else "")
    return stored


def option_env(build: dict, values: dict, env: dict) -> None:
    for option in build.get("options", []):
        if option["type"] not in ("env-combo", "env-check", "env-text", "env-dir"):
            continue
        key = option["key"]
        value = option_value(build, values, option)
        if option["type"] == "env-check":
            env[key] = (option.get("on", "") if value else option.get("off", "")) or ""
        else:
            text = str(value).strip()
            if option["type"] == "env-dir" and text:
                text = str(expand_path(text))
            env[key] = text


def build_launch_command(build: dict, values: dict, game_path: str, extra_args: str) -> list[str]:
    linux_dir = build_linux_dir(build, values)
    cmd = [str(linux_dir / "run.sh"), game_path, "--"]
    for option in build.get("options", []):
        if option["type"] != "arg-combo":
            continue
        value = str(option_value(build, values, option)).strip()
        if value:
            cmd.extend([option["key"], value])
    if extra_args.strip():
        cmd.extend(shlex.split(extra_args))
    return cmd


def parse_extra_env(text: str) -> dict[str, str]:
    env: dict[str, str] = {}
    for raw in (text or "").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        if key:
            env[key] = value
    return env


def build_environment(
    build: dict,
    values: dict,
    settings: dict,
    game_path: str,
    prefix: str,
    proton: str,
    saves_dir: Path,
) -> dict[str, str]:
    """The environment the wrapper needs, independent of the caller's shell."""
    env: dict[str, str] = {}

    for key, value in (build.get("env") or {}).items():
        env[key] = str(expand_path(value)) if value.startswith(("~", "/")) else str(value)

    option_env(build, values, env)

    env["LARP_LINUX_DATA"] = str(saves_dir)
    env["LARP_GAME_EXE"] = game_path
    env["WINEPREFIX"] = str(expand_path(prefix)) if prefix else ""
    env["LARP_LINUX_LOG"] = str(LOG_DIR / f"{build['id']}.log")

    if proton:
        env["PROTONPATH"] = str(expand_path(proton))

    runner_env = build.get("runner_env")
    if runner_env:
        env[runner_env] = str(values.get("runner") or (build.get("runners") or ["proton"])[0])

    env.update(parse_extra_env(values.get("extra_env", "")))

    return {key: value for key, value in env.items() if value != ""}


# ------------------------------------------------------------------ save sync


def backup_name(build_id: str) -> str:
    return f"{build_id}-{datetime.now().strftime('%Y%m%d-%H%M%S')}.tar.gz"


def snapshot_saves(saves_dir: Path, backup_dir: Path, build_id: str) -> Path | None:
    """Archive the shared saves. Returns the archive, or None if there is nothing to save."""
    if not saves_dir.is_dir():
        return None
    entries = [p for p in saves_dir.iterdir()]
    if not entries:
        return None
    backup_dir.mkdir(parents=True, exist_ok=True)
    archive = backup_dir / backup_name(build_id)
    counter = 2
    while archive.exists():  # two launches inside the same second
        stem = backup_name(build_id)[: -len(".tar.gz")]
        archive = backup_dir / f"{stem}-{counter}.tar.gz"
        counter += 1
    with tarfile.open(archive, "w:gz") as tar:
        for entry in entries:
            tar.add(entry, arcname=entry.name, recursive=True)
    return archive


def prune_backups(backup_dir: Path, keep: int) -> list[Path]:
    if keep < 1 or not backup_dir.is_dir():
        return []
    archives = sorted(backup_dir.glob("*.tar.gz"), key=lambda p: p.stat().st_mtime, reverse=True)
    removed: list[Path] = []
    for old in archives[keep:]:
        try:
            old.unlink()
            removed.append(old)
        except OSError:
            pass
    return removed


def restore_saves(archive: Path, saves_dir: Path, backup_dir: Path, build_id: str) -> Path | None:
    """Restore a snapshot, taking a pre-restore snapshot first when possible."""
    safety = snapshot_saves(saves_dir, backup_dir, f"{build_id}-pre-restore")
    saves_dir.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, "r:gz") as tar:
        try:
            tar.extractall(saves_dir, filter="data")
        except TypeError:  # Python < 3.12
            tar.extractall(saves_dir)
    return safety


def migrate_legacy_saves(saves_dir: Path, legacy_dirs: list[Path]) -> list[str]:
    """Import saves from the old per-build data directories, leaving them in place."""
    imported: list[str] = []
    saves_dir.mkdir(parents=True, exist_ok=True)
    for legacy in legacy_dirs:
        if not legacy.is_dir():
            continue
        if legacy.resolve() == saves_dir.resolve():
            continue
        moved_any = False
        for entry in legacy.iterdir():
            if entry.is_file() and entry.suffix in (".log", ".tmp"):
                continue
            dest = saves_dir / entry.name
            if dest.exists():
                continue
            if entry.is_dir():
                shutil.copytree(entry, dest, dirs_exist_ok=True)
            else:
                shutil.copy2(entry, dest)
            moved_any = True
        if moved_any:
            imported.append(str(legacy))
    return imported


# ----------------------------------------------------------------- the updater


def match_asset(releases: list[dict], asset_glob: str) -> tuple[dict, dict] | None:
    """Newest release (stable first) that carries an asset matching the glob."""
    for pool in (
        [r for r in releases if not r.get("prerelease")],
        releases,
    ):
        for release in pool:
            for asset in release.get("assets", []):
                if fnmatch.fnmatch(asset.get("name", ""), asset_glob):
                    return release, asset
    return None


def archive_root(extract_dir: Path) -> Path:
    """The folder holding the actual build files inside an extracted zip."""
    children = [p for p in extract_dir.iterdir()]
    nested = extract_dir / "Larp"
    if nested.is_dir():
        return nested
    if len(children) == 1 and children[0].is_dir():
        return children[0]
    return extract_dir


def is_preserved(relpath: str, patterns: list[str]) -> bool:
    return any(fnmatch.fnmatch(relpath, pattern) for pattern in patterns)


def should_update(current: str, tag: str) -> bool:
    if not tag:
        return False
    if not current:
        return True
    return current.strip().lower() != tag.strip().lower()


# ------------------------------------------------------------------- GUI parts


class SplashWindow(QWidget):
    """Frameless splash centered over the launcher window."""

    def __init__(self, pixmap: QPixmap, parent: QWidget | None = None) -> None:
        super().__init__(
            parent,
            Qt.WindowType.Window
            | Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.WindowStaysOnTopHint,
        )
        self.setStyleSheet("background-color: #111116; color: #e4e4e7;")
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        image = QLabel()
        image.setPixmap(pixmap)
        image.setAlignment(Qt.AlignmentFlag.AlignCenter)
        layout.addWidget(image)

        text = QLabel("Launching... (click to dismiss)")
        text.setAlignment(Qt.AlignmentFlag.AlignCenter)
        text.setStyleSheet("padding: 6px; font-size: 11px;")
        layout.addWidget(text)

        self.adjustSize()
        if parent is not None:
            center = parent.frameGeometry().center()
            rect = self.frameGeometry()
            rect.moveCenter(center)
            self.move(rect.topLeft())

    def mousePressEvent(self, _event) -> None:  # type: ignore[override]
        self.close()


class ViLauncher(QMainWindow):
    log_signal = Signal(str)
    status_signal = Signal(str)
    splash_close_signal = Signal()
    update_ready_signal = Signal(str, str, object)
    call_signal = Signal(object)

    def __init__(self, auto_launch: bool = False) -> None:
        super().__init__()
        self.setWindowTitle(f"{APP_NAME} - LARP / VODKA")
        self.resize(920, 840)

        self.settings = load_settings()
        self.builds = load_registry()
        self.values: dict = self.settings.setdefault("builds", {})
        self.current: str = ""
        self.opt_widgets: dict[str, QWidget] = {}
        self.option_specs: list[dict] = []
        self.proc: subprocess.Popen[str] | None = None
        self.drpc_proc: QProcess | None = None
        self.splash_win: SplashWindow | None = None

        self._bg_pixmap = QPixmap(str(BG_PATH)) if BG_PATH.is_file() else QPixmap()

        self.log_signal.connect(self._append_log)
        self.status_signal.connect(self._set_status)
        self.splash_close_signal.connect(self._close_splash)
        self.update_ready_signal.connect(self._confirm_update)
        self.call_signal.connect(self._run_on_main)

        self._ensure_dirs()
        self._migrate_once()
        self._build_ui()
        self._populate_builds()
        if self.drpc_chk.isChecked():
            QTimer.singleShot(0, self._start_drpc)

        if auto_launch:
            QTimer.singleShot(50, self.launch)

    # -- setup ---------------------------------------------------------------

    def _ensure_dirs(self) -> None:
        for directory in (self.saves_dir(), BACKUP_DIR, LOG_DIR, CONFIG_DIR):
            directory.mkdir(parents=True, exist_ok=True)

    def _migrate_once(self) -> None:
        if self.settings.get("migrated"):
            return
        saves_dir = self.saves_dir()
        imported = migrate_legacy_saves(saves_dir, LEGACY_DATA_DIRS)
        self.settings["migrated"] = True
        self.save_settings()
        self.pending_migration = imported

    def _build_ui(self) -> None:
        root = QWidget()
        self.setCentralWidget(root)
        self.setStyleSheet(
            """
            QGroupBox, QLabel, QCheckBox {
                color: #f0f0f0;
                background: transparent;
            }
            QGroupBox {
                background-color: rgba(15, 15, 20, 180);
                border: 1px solid rgba(255, 255, 255, 45);
                border-radius: 6px;
                margin-top: 8px;
                padding-top: 10px;
            }
            QGroupBox::title {
                subcontrol-origin: margin;
                left: 10px;
                padding: 0 4px;
            }
            QLineEdit, QComboBox, QTextEdit, QPushButton {
                background-color: rgba(20, 20, 28, 205);
                color: #f0f0f0;
                border: 1px solid rgba(255, 255, 255, 55);
                border-radius: 4px;
                padding: 4px 8px;
            }
            QPushButton:hover {
                background-color: rgba(45, 45, 65, 225);
            }
            QPushButton:disabled {
                color: #888890;
                background-color: rgba(20, 20, 28, 120);
            }
            """
        )
        layout = QVBoxLayout(root)

        # Build selector
        build_row = QHBoxLayout()
        build_row.addWidget(QLabel("Build:"))
        self.build_cb = QComboBox()
        self.build_cb.setMinimumWidth(180)
        self.build_cb.currentIndexChanged.connect(self._on_build_changed)
        build_row.addWidget(self.build_cb)
        self.build_info = QLabel("")
        self.build_info.setStyleSheet("color: #b9b9c4;")
        build_row.addWidget(self.build_info, 1)
        self.open_btn = QPushButton("Open Folder")
        self.open_btn.clicked.connect(self._open_build_folder)
        self.add_btn = QPushButton("Add Build...")
        self.add_btn.clicked.connect(self._add_build)
        build_row.addWidget(self.open_btn)
        build_row.addWidget(self.add_btn)
        layout.addLayout(build_row)

        # Game and prefix
        runner_box = QGroupBox("Game and runner")
        runner_layout = QVBoxLayout(runner_box)

        game_row = QHBoxLayout()
        game_row.addWidget(QLabel("Game Exe / Dir:"))
        self.game_edit = QLineEdit()
        game_row.addWidget(self.game_edit, 1)
        exe_btn = QPushButton("Exe...")
        exe_btn.clicked.connect(self._browse_game_exe)
        dir_btn = QPushButton("Dir...")
        dir_btn.clicked.connect(self._browse_game_dir)
        game_row.addWidget(exe_btn)
        game_row.addWidget(dir_btn)
        runner_layout.addLayout(game_row)

        proton_row = QHBoxLayout()
        self.runner_label = QLabel("Runner:")
        self.runner_cb = QComboBox()
        self.runner_runner_label = self.runner_label
        proton_row.addWidget(self.runner_label)
        proton_row.addWidget(self.runner_cb)
        proton_row.addWidget(QLabel("Proton:"))
        self.proton_cb = QComboBox()
        self.proton_cb.setEditable(True)
        self.proton_cb.addItem("(auto-detect)", "")
        for candidate in self._find_protons():
            self.proton_cb.addItem(candidate, candidate)
        proton_row.addWidget(self.proton_cb, 1)
        runner_layout.addLayout(proton_row)

        prefix_row = QHBoxLayout()
        prefix_row.addWidget(QLabel("Wine prefix:"))
        self.prefix_edit = QLineEdit()
        self.prefix_edit.setPlaceholderText("Build default")
        prefix_row.addWidget(self.prefix_edit, 1)
        prefix_btn = QPushButton("Dir...")
        prefix_btn.clicked.connect(self._browse_prefix)
        prefix_row.addWidget(prefix_btn)
        runner_layout.addLayout(prefix_row)

        drpc_row = QHBoxLayout()
        self.drpc_chk = QCheckBox("Discord Rich Presence")
        self.drpc_chk.setChecked(bool(self.settings.get("drpc", False)))
        self.drpc_chk.toggled.connect(self._on_drpc_toggled)
        drpc_row.addWidget(self.drpc_chk)
        drpc_row.addStretch(1)
        runner_layout.addLayout(drpc_row)

        layout.addWidget(runner_box)

        # Build options, generated from the registry schema
        self.options_box = QGroupBox("Build options")
        self.options_form = QFormLayout(self.options_box)
        layout.addWidget(self.options_box)

        # Advanced
        advanced_box = QGroupBox("Advanced (this build)")
        advanced_form = QFormLayout(advanced_box)
        self.extra_args_edit = QLineEdit()
        self.extra_args_edit.setPlaceholderText("Extra vodka/larp CLI flags, e.g. --stream-budget 8000")
        advanced_form.addRow("Extra args:", self.extra_args_edit)
        self.extra_env_edit = QLineEdit()
        self.extra_env_edit.setPlaceholderText("Extra environment, e.g. LARP_LOOP_SHAPE=1")
        advanced_form.addRow("Extra env:", self.extra_env_edit)
        layout.addWidget(advanced_box)

        # Shared saves
        saves_box = QGroupBox("Save files (shared by every build)")
        saves_layout = QVBoxLayout(saves_box)
        saves_row = QHBoxLayout()
        self.saves_edit = QLineEdit(str(self.saves_dir()))
        saves_row.addWidget(self.saves_edit, 1)
        saves_btn = QPushButton("Dir...")
        saves_btn.clicked.connect(self._browse_saves)
        saves_row.addWidget(saves_btn)
        saves_open_btn = QPushButton("Open")
        saves_open_btn.clicked.connect(lambda: self._open_path(self.saves_dir()))
        saves_row.addWidget(saves_open_btn)
        saves_layout.addLayout(saves_row)

        saves_actions = QHBoxLayout()
        self.saves_info = QLabel("")
        self.saves_info.setStyleSheet("color: #b9b9c4;")
        saves_actions.addWidget(self.saves_info, 1)
        backup_btn = QPushButton("Backup Now")
        backup_btn.clicked.connect(self._backup_now)
        restore_btn = QPushButton("Restore...")
        restore_btn.clicked.connect(self._restore_pick)
        saves_actions.addWidget(backup_btn)
        saves_actions.addWidget(restore_btn)
        saves_layout.addLayout(saves_actions)
        layout.addWidget(saves_box)

        # Actions
        action_row = QHBoxLayout()
        self.launch_btn = QPushButton("Launch Game")
        self.launch_btn.setMinimumHeight(36)
        self.launch_btn.clicked.connect(self.launch)
        self.stop_btn = QPushButton("Stop")
        self.stop_btn.setEnabled(False)
        self.stop_btn.clicked.connect(self.stop_process)
        self.dry_btn = QPushButton("Dry Run")
        self.dry_btn.clicked.connect(self.dry_run)
        self.save_btn = QPushButton("Save Settings")
        self.save_btn.clicked.connect(self._save_clicked)
        for button in (self.launch_btn, self.stop_btn, self.dry_btn, self.save_btn):
            action_row.addWidget(button)
        layout.addLayout(action_row)

        tool_row = QHBoxLayout()
        self.check_btn = QPushButton("Check Setup")
        self.check_btn.clicked.connect(self.check_setup)
        self.setup_btn = QPushButton("Install Shader Compiler")
        self.setup_btn.clicked.connect(self.install_compiler)
        self.update_btn = QPushButton("Update Build")
        self.update_btn.clicked.connect(self.check_update)
        self.clear_btn = QPushButton("Clear Log")
        self.clear_btn.clicked.connect(lambda: self.log_text.clear())
        for button in (self.check_btn, self.setup_btn, self.update_btn, self.clear_btn):
            tool_row.addWidget(button)
        layout.addLayout(tool_row)

        self.log_text = QTextEdit()
        self.log_text.setReadOnly(True)
        self.log_text.setStyleSheet(
            "background-color: rgba(12, 12, 18, 215); color: #e4e4e7; font-family: monospace; font-size: 9pt;"
        )
        layout.addWidget(self.log_text, 1)

        self.status_lbl = QLabel("Ready")
        layout.addWidget(self.status_lbl)

    def _find_protons(self) -> list[str]:
        roots = [
            Path.home() / ".local/share/Steam/compatibilitytools.d",
            Path.home() / ".steam/root/compatibilitytools.d",
            Path("/usr/share/steam/compatibilitytools.d"),
            Path.home() / ".local/share/Steam/steamapps/common",
            Path.home() / ".steam/root/steamapps/common",
            Path.home() / ".var/app/com.valvesoftware.Steam/.local/share/Steam/compatibilitytools.d",
            Path.home() / ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common",
        ]
        found: list[str] = []
        seen: set[str] = set()
        for root in roots:
            if not root.is_dir():
                continue
            for entry in sorted(root.iterdir(), reverse=True):
                if not entry.is_dir():
                    continue
                proton = entry / "proton"
                if not (proton.is_file() and os.access(proton, os.X_OK)):
                    continue
                resolved = str(entry.resolve())
                if resolved in seen:
                    continue
                seen.add(resolved)
                found.append(resolved)
        return found

    # -- persistence ---------------------------------------------------------

    def saves_dir(self) -> Path:
        return expand_path(self.settings.get("saves_dir") or SAVES_DEFAULT)

    def save_settings(self) -> None:
        self.settings["saves_dir"] = str(self.saves_dir())
        self.settings["builds"] = self.values
        write_json(SETTINGS_PATH, self.settings)

    def _save_clicked(self) -> None:
        self._store_widgets()
        self.settings["game_path"] = self.game_edit.text().strip()
        self.save_settings()
        self._set_status(f"Saved {SETTINGS_PATH}")
        self._append_log(f"[launcher] Settings saved to {SETTINGS_PATH}")
        self._refresh_saves_info()

    def _build_by_id(self, build_id: str) -> dict | None:
        for build in self.builds:
            if build["id"] == build_id:
                return build
        return None

    def _values_for(self, build_id: str) -> dict:
        return self.values.setdefault(build_id, {})

    def _populate_builds(self) -> None:
        self.build_cb.blockSignals(True)
        self.build_cb.clear()
        if not self.builds:
            self.build_cb.blockSignals(False)
            QMessageBox.critical(
                self,
                "No builds",
                f"No builds in the registry.\n\nCheck {DEFAULT_REGISTRY}.",
            )
            return
        for build in self.builds:
            self.build_cb.addItem(build.get("name", build["id"]), build["id"])
        wanted = self.settings.get("current_build") or self.build_cb.itemData(0)
        index = self.build_cb.findData(wanted)
        self.build_cb.setCurrentIndex(max(0, index))
        self.build_cb.blockSignals(False)
        self.game_edit.setText(self.settings.get("game_path", ""))
        self._load_build(self.build_cb.currentData())
        self._refresh_saves_info()
        if getattr(self, "pending_migration", None):
            self._append_log(
                "[saves] Imported existing saves from " + ", ".join(self.pending_migration)
            )
        self.pending_migration = []

    def _on_build_changed(self, _index: int) -> None:
        self._store_widgets()
        self.save_settings()
        self._load_build(self.build_cb.currentData())

    def _load_build(self, build_id: str | None) -> None:
        if not build_id:
            return
        build = self._build_by_id(build_id)
        if build is None:
            return
        self.current = build_id
        self.settings["current_build"] = build_id
        values = self._values_for(build_id)

        # Runner and Proton
        runners = build.get("runners") or []
        self.runner_cb.clear()
        for runner in runners:
            self.runner_cb.addItem(runner)
        has_runner = bool(build.get("runner_env") and runners)
        self.runner_label.setVisible(has_runner)
        self.runner_cb.setVisible(has_runner)
        if has_runner:
            stored_runner = values.get("runner") or runners[0]
            index = self.runner_cb.findText(stored_runner)
            self.runner_cb.setCurrentIndex(max(0, index))

        proton = values.get("proton", "")
        if proton:
            index = self.proton_cb.findText(proton)
            if index >= 0:
                self.proton_cb.setCurrentIndex(index)
            else:
                self.proton_cb.setCurrentText(proton)
        else:
            self.proton_cb.setCurrentIndex(0)

        prefix = values.get("prefix") or build.get("prefix_default", "")
        self.prefix_edit.setText(prefix)
        self.prefix_edit.setPlaceholderText(build.get("prefix_default", ""))

        self.extra_args_edit.setText(values.get("extra_args", ""))
        self.extra_env_edit.setText(values.get("extra_env", ""))

        self._rebuild_options(build, values)
        self._refresh_build_info(build, values)

    def _rebuild_options(self, build: dict, values: dict) -> None:
        while self.options_form.rowCount():
            self.options_form.removeRow(0)
        self.opt_widgets = {}
        self.option_specs = build.get("options", [])

        stored_options = values.get("options") or {}
        grid = QGridLayout()
        grid.setHorizontalSpacing(12)
        grid.setVerticalSpacing(6)
        row = column = 0
        for option in self.option_specs:
            key = option["key"]
            kind = option["type"]
            label = option.get("label", key)
            current = stored_options.get(key, option.get("default", False if kind == "env-check" else ""))

            if kind == "env-check":
                widget = QCheckBox(label)
                widget.setChecked(bool(current))
                grid.addWidget(widget, row, column, 1, 2)
            else:
                if kind == "arg-combo":
                    caption = QLabel(label)
                else:
                    caption = QLabel(label + ":")
                widget = QComboBox()
                widget.setEditable(True)
                for value in option.get("values", []):
                    widget.addItem("default" if value == "" else str(value), value)
                text = str(current)
                index = widget.findData(text)
                if index >= 0:
                    widget.setCurrentIndex(index)
                else:
                    widget.setCurrentText(text)
                holder = QHBoxLayout()
                holder.setContentsMargins(0, 0, 0, 0)
                holder.addWidget(caption)
                holder.addWidget(widget, 1)
                if kind == "env-dir":
                    browse = QPushButton("Dir...")
                    browse.clicked.connect(lambda _=False, w=widget: self._browse_into(w))
                    holder.addWidget(browse)
                container = QWidget()
                container.setLayout(holder)
                grid.addWidget(container, row, column, 1, 2)

            self.opt_widgets[key] = widget
            row += 1
            if row >= 5:
                row = 0
                column += 2

        self.options_form.addRow(grid)
        self.options_box.setVisible(bool(self.option_specs))

    def _store_widgets(self) -> None:
        if not self.current:
            return
        values = self._values_for(self.current)
        build = self._build_by_id(self.current) or {}
        values["prefix"] = self.prefix_edit.text().strip()
        proton = self.proton_cb.currentText().strip()
        values["proton"] = "" if proton == "(auto-detect)" else proton
        if build.get("runner_env"):
            values["runner"] = self.runner_cb.currentText().strip()
        options: dict = {}
        for option in self.option_specs:
            widget = self.opt_widgets.get(option["key"])
            if widget is None:
                continue
            if option["type"] == "env-check":
                options[option["key"]] = bool(widget.isChecked())
            elif isinstance(widget, QComboBox):
                text = widget.currentText().strip()
                options[option["key"]] = "" if text == "default" else text
            else:
                options[option["key"]] = widget.text().strip()
        values["options"] = options
        values["extra_args"] = self.extra_args_edit.text().strip()
        values["extra_env"] = self.extra_env_edit.text().strip()

    def _refresh_build_info(self, build: dict, values: dict) -> None:
        path = build_path(build, values)
        version = build_version(build, values)
        exists = (path / build.get("linux_dir", "linux") / "run.sh").is_file()
        parts = [build["id"]]
        if version:
            parts.append(version)
        parts.append(str(path))
        if not exists:
            parts.append("run.sh missing")
        self.build_info.setText("  |  ".join(parts))
        self.build_info.setStyleSheet("color: #f0b4b4;" if not exists else "color: #b9b9c4;")
        setup = build_linux_dir(build, values) / "setup.sh"
        supports_install = setup.is_file() and "--install-compiler" in setup.read_text(
            encoding="utf-8", errors="replace"
        )
        self.setup_btn.setVisible(supports_install)
        self.update_btn.setEnabled(bool((build.get("update") or {}).get("repo")))

    def _refresh_saves_info(self) -> None:
        saves_dir = self.saves_dir()
        size, newest = dir_stats(saves_dir)
        archives = sorted(BACKUP_DIR.glob("*.tar.gz"), key=lambda p: p.stat().st_mtime, reverse=True)
        text = f"{human_size(size)} in {saves_dir}"
        if newest:
            text += f", last write {datetime.fromtimestamp(newest).strftime('%Y-%m-%d %H:%M')}"
        text += f"  |  {len(archives)} backups"
        if archives:
            text += f", newest {archives[0].name}"
        self.saves_info.setText(text)

    # -- browse helpers ------------------------------------------------------

    def _browse_into(self, widget: QComboBox) -> None:
        path = QFileDialog.getExistingDirectory(self, "Select Folder", str(Path.home()))
        if path:
            widget.setCurrentText(path)

    def _browse_game_exe(self) -> None:
        path, _ = QFileDialog.getOpenFileName(
            self, f"Select {GAME_EXE_NAME}", "", "Executables (*.exe);;All files (*.*)"
        )
        if path:
            self.game_edit.setText(path)

    def _browse_game_dir(self) -> None:
        path = QFileDialog.getExistingDirectory(self, "Select Game Directory")
        if path:
            self.game_edit.setText(path)

    def _browse_prefix(self) -> None:
        path = QFileDialog.getExistingDirectory(self, "Select Wine Prefix")
        if path:
            self.prefix_edit.setText(path)

    def _browse_saves(self) -> None:
        path = QFileDialog.getExistingDirectory(self, "Select shared saves folder", str(self.saves_dir()))
        if path:
            self.saves_edit.setText(path)
            self.settings["saves_dir"] = path
            self.save_settings()
            self._refresh_saves_info()

    def _open_path(self, path: Path) -> None:
        try:
            subprocess.Popen(["xdg-open", str(path)])
        except Exception as exc:
            self._append_log(f"[launcher] xdg-open failed: {exc}")

    def _open_build_folder(self) -> None:
        build = self._build_by_id(self.current)
        if build:
            self._open_path(build_path(build, self._values_for(self.current)))

    # -- process handling ----------------------------------------------------

    def _append_log(self, text: str) -> None:
        self.log_text.append(str(text).rstrip("\n"))

    def _set_status(self, text: str) -> None:
        self.status_lbl.setText(text)

    def _set_running(self, running: bool) -> None:
        for button in (self.launch_btn, self.dry_btn, self.check_btn, self.setup_btn, self.update_btn):
            button.setEnabled(not running)
        self.stop_btn.setEnabled(running)
        self.build_cb.setEnabled(not running)

    def _on_run_finished(self) -> None:
        self._set_running(False)
        self._refresh_saves_info()

    def _run_on_main(self, fn) -> None:
        """Run a callable in the GUI thread; worker threads have no event loop."""
        try:
            fn()
        except Exception as exc:
            self._append_log(f"[launcher] UI callback failed: {exc}")

    def _show_splash(self) -> None:
        self._close_splash()
        if not SPLASH_PATH.is_file():
            return
        pixmap = QPixmap(str(SPLASH_PATH))
        if pixmap.isNull():
            return
        self.splash_win = SplashWindow(pixmap, self)
        self.splash_win.show()
        QTimer.singleShot(30 * 60 * 1000, self._close_splash)

    def _close_splash(self) -> None:
        if self.splash_win is not None:
            self.splash_win.close()
            self.splash_win = None

    def _run_subprocess(self, cmd: list[str], extra_env: dict[str, str], watch_first_frame: bool) -> None:
        if self.proc is not None and self.proc.poll() is None:
            QMessageBox.warning(self, "Busy", "A process is already running.")
            return

        self._set_running(True)
        self._set_status(f"Running: {' '.join(cmd)}")
        self._append_log(f"$ {' '.join(cmd)}")

        script = Path(cmd[0])
        if script.suffix == ".sh" and script.is_file() and not os.access(script, os.X_OK):
            script.chmod(script.stat().st_mode | 0o111)

        env = os.environ.copy()
        env.update({key: value for key, value in extra_env.items() if value != ""})

        def worker() -> None:
            try:
                self.proc = subprocess.Popen(
                    cmd,
                    cwd=str(script.parent),
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                    errors="replace",
                    start_new_session=True,
                )
                assert self.proc.stdout is not None
                for line in self.proc.stdout:
                    self.log_signal.emit(line)
                    if watch_first_frame and FIRST_FRAME_MARKER in line:
                        self.splash_close_signal.emit()
                rc = self.proc.wait()
            except Exception as exc:
                self.log_signal.emit(f"[launcher] Error: {exc}")
                rc = -1
            finally:
                self.proc = None
                self.splash_close_signal.emit()
                self.status_signal.emit(f"Exited with code {rc}")
                self.call_signal.emit(self._on_run_finished)

        threading.Thread(target=worker, daemon=True).start()

    # -- launch paths --------------------------------------------------------

    def _prepare_launch(self) -> tuple[dict, dict, Path, Path, str, dict] | None:
        self._store_widgets()
        build = self._build_by_id(self.current)
        if build is None:
            return None
        values = self._values_for(self.current)
        game_path = self.game_edit.text().strip()
        if not game_path:
            QMessageBox.critical(self, "Missing Game Path", f"Select {GAME_EXE_NAME} or its folder first.")
            return None
        linux_dir = build_linux_dir(build, values)
        run_sh = linux_dir / "run.sh"
        if not run_sh.is_file():
            QMessageBox.critical(
                self,
                "Build not found",
                f"{run_sh} does not exist.\n\nFix the path in {REGISTRY_PATH} or reinstall the build.",
            )
            return None

        self.settings["game_path"] = game_path
        self.save_settings()

        saves_dir = self.saves_dir()
        saves_dir.mkdir(parents=True, exist_ok=True)
        if self.settings.get("backup_before_launch", True):
            archive = snapshot_saves(saves_dir, BACKUP_DIR, self.current)
            if archive is not None:
                self._append_log(f"[saves] Backup {archive.name}")
                prune_backups(BACKUP_DIR, int(self.settings.get("backup_keep", 15)))

        proton = str(values.get("proton") or "").strip()
        prefix = self.prefix_edit.text().strip() or build.get("prefix_default", "")
        env = build_environment(build, values, self.settings, game_path, prefix, proton, saves_dir)
        return build, values, linux_dir, run_sh, game_path, env

    def launch(self) -> None:
        prepared = self._prepare_launch()
        if prepared is None:
            return
        build, values, linux_dir, run_sh, game_path, env = prepared
        cmd = build_launch_command(build, values, game_path, values.get("extra_args", ""))
        if self.drpc_chk.isChecked():
            self._start_drpc()
        self._show_splash()
        self._run_subprocess(cmd, env, watch_first_frame=True)

    def dry_run(self) -> None:
        prepared = self._prepare_launch()
        if prepared is None:
            return
        build, values, _linux_dir, _run_sh, game_path, env = prepared
        cmd = build_launch_command(build, values, game_path, values.get("extra_args", ""))
        cmd.insert(1, "--dry-run")
        self._run_subprocess(cmd, env, watch_first_frame=False)

    def stop_process(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            try:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGTERM)
                self._append_log("[launcher] Sent SIGTERM to the process group")
            except Exception as exc:
                self._append_log(f"[launcher] Stop failed: {exc}")

    # -- Discord Rich Presence ----------------------------------------------

    def _on_drpc_toggled(self, checked: bool) -> None:
        self.settings["drpc"] = checked
        self.save_settings()
        if checked:
            self._start_drpc()
        else:
            self._stop_drpc()

    def _start_drpc(self) -> None:
        if not DRPC_SCRIPT.is_file():
            self._append_log(f"[drpc] Missing {DRPC_SCRIPT}")
            self.drpc_chk.blockSignals(True)
            self.drpc_chk.setChecked(False)
            self.drpc_chk.blockSignals(False)
            return
        if self.drpc_proc is not None and self.drpc_proc.state() != QProcess.ProcessState.NotRunning:
            return
        self.drpc_proc = QProcess(self)
        self.drpc_proc.setWorkingDirectory(str(PROJECT_DIR))
        self.drpc_proc.setProcessChannelMode(QProcess.ProcessChannelMode.MergedChannels)
        self.drpc_proc.readyReadStandardOutput.connect(self._read_drpc)
        self.drpc_proc.finished.connect(lambda *_: self._append_log("[drpc] Stopped"))
        self.drpc_proc.start(sys.executable, [str(DRPC_SCRIPT)])
        self._append_log("[drpc] Discord Rich Presence started")

    def _read_drpc(self) -> None:
        if self.drpc_proc is None:
            return
        data = bytes(self.drpc_proc.readAllStandardOutput()).decode("utf-8", errors="replace")
        for line in data.splitlines():
            if line.strip():
                self._append_log(f"[drpc] {line.strip()}")

    def _stop_drpc(self) -> None:
        if self.drpc_proc is not None and self.drpc_proc.state() != QProcess.ProcessState.NotRunning:
            self.drpc_proc.terminate()
            self.drpc_proc.waitForFinished(1000)
            self._append_log("[drpc] Discord Rich Presence stopped")

    def check_setup(self) -> None:
        build = self._build_by_id(self.current)
        if build is None:
            return
        values = self._values_for(self.current)
        self._store_widgets()
        setup = build_linux_dir(build, values) / "setup.sh"
        if not setup.is_file():
            QMessageBox.critical(self, "Setup missing", f"{setup} does not exist.")
            return
        prefix = self.prefix_edit.text().strip() or build.get("prefix_default", "")
        env = build_environment(
            build,
            values,
            self.settings,
            self.game_edit.text().strip(),
            prefix,
            str(values.get("proton") or ""),
            self.saves_dir(),
        )
        self._run_subprocess([str(setup), "--check"], env, watch_first_frame=False)

    def install_compiler(self) -> None:
        build = self._build_by_id(self.current)
        if build is None:
            return
        values = self._values_for(self.current)
        self._store_widgets()
        setup = build_linux_dir(build, values) / "setup.sh"
        if not setup.is_file():
            return
        prefix = self.prefix_edit.text().strip() or build.get("prefix_default", "")
        env = build_environment(
            build,
            values,
            self.settings,
            self.game_edit.text().strip(),
            prefix,
            str(values.get("proton") or ""),
            self.saves_dir(),
        )
        self._run_subprocess([str(setup), "--install-compiler"], env, watch_first_frame=False)

    # -- saves ---------------------------------------------------------------

    def _backup_now(self) -> None:
        saves_dir = self.saves_dir()
        archive = snapshot_saves(saves_dir, BACKUP_DIR, self.current or "manual")
        if archive is None:
            self._set_status("Nothing to back up yet")
            return
        prune_backups(BACKUP_DIR, int(self.settings.get("backup_keep", 15)))
        self._append_log(f"[saves] Backup {archive.name}")
        self._set_status(f"Backup written to {archive}")
        self._refresh_saves_info()

    def _restore_pick(self) -> None:
        archives = sorted(BACKUP_DIR.glob("*.tar.gz"), key=lambda p: p.stat().st_mtime, reverse=True)
        if not archives:
            QMessageBox.information(self, "No backups", f"No backups in {BACKUP_DIR} yet.")
            return
        labels = [
            f"{a.name}  ({human_size(a.stat().st_size)}, {datetime.fromtimestamp(a.stat().st_mtime).strftime('%Y-%m-%d %H:%M')})"
            for a in archives
        ]
        choice, ok = QInputDialog.getItem(self, "Restore saves", "Backup:", labels, 0, False)
        if not ok or not choice:
            return
        archive = archives[labels.index(choice)]
        reply = QMessageBox.question(
            self,
            "Restore saves",
            f"Restore {archive.name} over {self.saves_dir()}?\n\n"
            "A pre-restore backup is taken first.",
        )
        if reply != QMessageBox.StandardButton.Yes:
            return
        try:
            safety = restore_saves(archive, self.saves_dir(), BACKUP_DIR, self.current or "restore")
        except Exception as exc:
            QMessageBox.critical(self, "Restore failed", str(exc))
            self._append_log(f"[saves] Restore failed: {exc}")
            return
        if safety is not None:
            self._append_log(f"[saves] Pre-restore backup {safety.name}")
        self._append_log(f"[saves] Restored {archive.name}")
        self._set_status(f"Restored {archive.name}")
        self._refresh_saves_info()

    # -- updates -------------------------------------------------------------

    def check_update(self) -> None:
        build = self._build_by_id(self.current)
        if build is None:
            return
        spec = build.get("update") or {}
        repo = spec.get("repo")
        if not repo:
            QMessageBox.information(self, "No updater", f"{build.get('name', build['id'])} has no update source configured.")
            return
        if self.proc is not None and self.proc.poll() is None:
            QMessageBox.warning(self, "Busy", "Stop the running process before updating.")
            return
        self._store_widgets()
        self.save_settings()
        self.update_btn.setEnabled(False)
        self._set_status(f"Checking {repo}...")
        self._append_log(f"[updater] Checking {repo} for {spec.get('asset_glob')}")

        values = self._values_for(self.current)
        current = build_version(build, values)
        build_id = self.current

        def worker() -> None:
            try:
                request = urllib.request.Request(
                    f"https://api.github.com/repos/{repo}/releases?per_page=20",
                    headers={"User-Agent": "vi-launcher"},
                )
                with urllib.request.urlopen(request, timeout=20) as response:
                    releases = json.loads(response.read().decode("utf-8"))
                match = match_asset(releases, spec.get("asset_glob", "*"))
                if not match:
                    raise RuntimeError(f"No asset matching {spec.get('asset_glob')} in recent releases")
                release, asset = match
                tag = release.get("tag_name", "")
                if not should_update(current, tag):
                    self.log_signal.emit(f"[updater] Already up to date ({tag})")
                    self.status_signal.emit(f"Already up to date ({tag})")
                    self.call_signal.emit(lambda: self.update_btn.setEnabled(True))
                    return
                self.update_ready_signal.emit(build_id, tag, asset)
            except Exception as exc:
                self.log_signal.emit(f"[updater] Check failed: {exc}")
                self.status_signal.emit("Update check failed")
                self.call_signal.emit(lambda: self.update_btn.setEnabled(True))

        threading.Thread(target=worker, daemon=True).start()

    def _confirm_update(self, build_id: str, tag: str, asset: dict) -> None:
        build = self._build_by_id(build_id)
        if build is None:
            return
        values = self._values_for(build_id)
        size_mb = asset.get("size", 0) / (1024 * 1024)
        reply = QMessageBox.question(
            self,
            "Update available",
            f"{build.get('name', build_id)}: {tag}\n"
            f"Asset: {asset.get('name')} ({size_mb:.1f} MB)\n"
            f"Installed: {build_version(build, values) or 'unknown'}\n\n"
            f"Files listed under preserve in the registry are kept. Install update?",
        )
        if reply != QMessageBox.StandardButton.Yes:
            self._set_status("Update cancelled")
            self.update_btn.setEnabled(True)
            return
        self._apply_update(build, values, tag, asset)

    def _apply_update(self, build: dict, values: dict, tag: str, asset: dict) -> None:
        spec = build.get("update") or {}
        target = build_path(build, values)
        url = asset["browser_download_url"]
        self._set_status(f"Downloading {asset['name']}...")
        self._append_log(f"[updater] Downloading {url}")

        preserve = spec.get("preserve", [])
        caches = [expand_path(p) for p in spec.get("clear_cache", [])]

        def worker() -> None:
            tmp_dir = Path(tempfile.mkdtemp(prefix="vi-update-"))
            ok = False
            try:
                archive = tmp_dir / asset["name"]
                request = urllib.request.Request(url, headers={"User-Agent": "vi-launcher"})
                with urllib.request.urlopen(request, timeout=300) as response, archive.open("wb") as out:
                    shutil.copyfileobj(response, out)

                extract_dir = tmp_dir / "extracted"
                with zipfile.ZipFile(archive) as zf:
                    zf.extractall(extract_dir)
                root = archive_root(extract_dir)

                backups: dict[Path, Path] = {}
                for relpath in preserve:
                    for source in target.glob(relpath):
                        if source.is_file():
                            backup = tmp_dir / "preserve" / relpath
                            backup.parent.mkdir(parents=True, exist_ok=True)
                            shutil.copy2(source, backup)
                            backups[source] = backup

                for item in root.iterdir():
                    destination = target / item.name
                    if item.is_dir():
                        shutil.copytree(item, destination, dirs_exist_ok=True)
                    else:
                        shutil.copy2(item, destination)

                for destination, backup in backups.items():
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(backup, destination)

                for script in (target / build.get("linux_dir", "linux")).glob("*.sh"):
                    script.chmod(script.stat().st_mode | 0o111)

                for cache in caches:
                    if cache.is_dir():
                        for child in cache.iterdir():
                            if child.is_dir():
                                shutil.rmtree(child, ignore_errors=True)
                            else:
                                child.unlink(missing_ok=True)

                self.log_signal.emit(f"[updater] Updated {build['id']} to {tag}")
                ok = True
            except Exception as exc:
                self.log_signal.emit(f"[updater] Update failed: {exc}")
            finally:
                shutil.rmtree(tmp_dir, ignore_errors=True)
                if ok:
                    self.status_signal.emit(f"Updated to {tag}")
                    self.call_signal.emit(lambda: self._after_update(build["id"], tag))
                else:
                    self.status_signal.emit("Update failed")
                    self.call_signal.emit(lambda: self.update_btn.setEnabled(True))

        threading.Thread(target=worker, daemon=True).start()

    def _after_update(self, build_id: str, tag: str) -> None:
        self._values_for(build_id)["installed_tag"] = tag
        self.save_settings()
        self._load_build(build_id)
        self.update_btn.setEnabled(True)
        QMessageBox.information(self, "Update complete", f"Updated to {tag}")

    # -- add build -----------------------------------------------------------

    def _add_build(self) -> None:
        directory = QFileDialog.getExistingDirectory(self, "Select a build folder")
        if not directory:
            return
        path = Path(directory)
        linux_dir = path / "linux"
        if not (linux_dir / "run.sh").is_file():
            QMessageBox.critical(self, "Not a build", f"{linux_dir}/run.sh was not found in that folder.")
            return

        exe_names = [p.name.lower() for p in path.glob("*.exe")]
        if any("vodka" in name for name in exe_names):
            template_id = "vodka"
        elif any("larp" in name for name in exe_names):
            template_id = "larp-amd" if "amd" in path.name.lower() else "larp"
        else:
            template_id = ""

        defaults = read_json(DEFAULT_REGISTRY, {}).get("builds", {})
        template = defaults.get(template_id) or {
            "id": "",
            "name": "",
            "order": 50,
            "linux_dir": "linux",
            "exe_hint": "",
            "prefix_default": "~/.local/share/vi-launcher/pfx",
            "env": {},
            "options": [
                {"key": "--console", "label": "Console", "type": "arg-combo",
                 "values": ["series-x", "series-s"], "default": "series-x"},
                {"key": "LARP_FRAME_RATE", "label": "FPS", "type": "env-combo",
                 "values": ["60", "40", "30", "120", "0"], "default": "60"},
                {"key": "LARP_DISPLAY_MODE", "label": "Borderless fullscreen", "type": "env-check",
                 "on": "borderless", "off": "", "default": True},
                {"key": "MANGOHUD", "label": "MangoHud", "type": "env-check",
                 "on": "1", "off": "", "default": True},
            ],
            "update": {},
            "version": {},
        }

        default_name = path.name
        name, ok = QInputDialog.getText(self, "Add build", "Display name:", text=default_name)
        if not ok or not name.strip():
            return
        name = name.strip()
        build_id = re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-") or "build"
        overlay = read_json(REGISTRY_PATH, {"builds": {}})
        overlay.setdefault("builds", {})
        entry = json.loads(json.dumps(template))
        entry.update({"id": build_id, "name": name, "path": str(path), "order": len(self.builds) * 10 + 100})
        overlay["builds"][build_id] = entry
        write_json(REGISTRY_PATH, overlay)

        self._values_for(build_id)["path"] = str(path)
        self.save_settings()
        self.builds = load_registry()
        self._populate_builds()
        index = self.build_cb.findData(build_id)
        if index >= 0:
            self.build_cb.setCurrentIndex(index)
        self._append_log(f"[launcher] Added build {name} at {path}")

    # -- window --------------------------------------------------------------

    def paintEvent(self, event) -> None:  # type: ignore[override]
        super().paintEvent(event)
        if not self._bg_pixmap.isNull():
            painter = QPainter(self)
            scaled = self._bg_pixmap.scaled(
                self.size(),
                Qt.AspectRatioMode.KeepAspectRatioByExpanding,
                Qt.TransformationMode.SmoothTransformation,
            )
            x = (self.width() - scaled.width()) // 2
            y = (self.height() - scaled.height()) // 2
            painter.drawPixmap(x, y, scaled)
            painter.fillRect(self.rect(), QColor(12, 12, 18, 165))

    def closeEvent(self, event) -> None:  # type: ignore[override]
        self._store_widgets()
        self.save_settings()
        self._close_splash()
        if self.drpc_proc is not None and self.drpc_proc.state() != QProcess.ProcessState.NotRunning:
            self.drpc_proc.terminate()
        if self.proc is not None and self.proc.poll() is None:
            try:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGTERM)
            except Exception:
                self.proc.terminate()
        super().closeEvent(event)


def main() -> int:
    app = QApplication(sys.argv)
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    lock = QLockFile(str(CONFIG_DIR / "launcher.lock"))
    lock.setStaleLockTime(30_000)
    if not lock.tryLock(100):
        QMessageBox.warning(None, APP_NAME, f"{APP_NAME} is already running.")
        return 1
    window = ViLauncher(auto_launch="--launch" in sys.argv[1:])
    window.show()
    app.aboutToQuit.connect(lock.unlock)
    return app.exec()


if __name__ == "__main__":
    raise SystemExit(main())
