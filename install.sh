#!/usr/bin/env bash
# Install Lucid for the current user: build the Rust binary, install it
# to ~/.local/bin, seed settings, and create a single menu entry.
# Re-running is safe: it never overwrites settings that already exist.
# Config/data stay under vi-launcher/ so existing saves and settings are kept.
set -euo pipefail

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
config_home=${XDG_CONFIG_HOME:-$HOME/.config}
data_home=${XDG_DATA_HOME:-$HOME/.local/share}
config_dir=$config_home/vi-launcher
settings=$config_dir/settings.json
saves_dir=$data_home/vi-launcher/saves
bin_dir=$HOME/.local/bin

mkdir -p -- "$config_dir" "$data_home/vi-launcher/backups" "$data_home/vi-launcher/logs" \
    "$saves_dir" "$data_home/applications" "$data_home/icons/hicolor/256x256/apps" "$bin_dir"

# Build the Rust binary.
if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo is required to build Lucid" >&2
    exit 1
fi
(cd -- "$project_dir" && cargo build --release)

install --mode=0755 -- "$project_dir/target/release/lucid" "$bin_dir/lucid"
rm -f -- "$bin_dir/vi-launcher"

if [[ ! -f $settings ]]; then
    python3 - "$settings" "$saves_dir" <<'PY'
import json
import os
import sys
from pathlib import Path

settings_path = Path(sys.argv[1])
saves_dir = sys.argv[2]

settings = {
    "game_path": "",
    "saves_dir": saves_dir,
    "backup_keep": 15,
    "backup_before_launch": True,
    "current_build": "larp",
    "migrated": False,
    "hide_legacy_builds": [],
    "builds": {},
    "drpc": False,
}

legacy = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "larp" / "linux.env"
legacy_values = {}
if legacy.is_file():
    for raw in legacy.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        legacy_values[key.strip()] = value

if legacy_values.get("LARP_GAME_EXE"):
    settings["game_path"] = legacy_values["LARP_GAME_EXE"]

larp = {}
if legacy_values.get("PROTONPATH"):
    larp["proton"] = legacy_values["PROTONPATH"]
startup = {}
for env_key, option_key in (
    ("LARP_FRAME_RATE", "LARP_FRAME_RATE"),
    ("LARP_LINUX_GPU", "LARP_LINUX_GPU"),
    ("LARP_UPSCALER", "LARP_UPSCALER"),
    ("LARP_UPSCALER_SCALE", "LARP_UPSCALER_SCALE"),
):
    if legacy_values.get(env_key):
        startup[option_key] = legacy_values[env_key]
if legacy_values.get("LARP_DISPLAY_MODE") == "borderless":
    startup["LARP_DISPLAY_MODE"] = True
if legacy_values.get("LARP_WINE_NO_SPARSE") == "0":
    startup["LARP_WINE_NO_SPARSE"] = True
if legacy_values.get("LARP_STALL_S"):
    startup["LARP_STALL_S"] = True
if legacy_values.get("MANGOHUD") == "1":
    startup["MANGOHUD"] = True
if startup:
    larp["options"] = startup
if legacy_values.get("MANGOHUD_CONFIG"):
    larp["extra_env"] = f"MANGOHUD_CONFIG={legacy_values['MANGOHUD_CONFIG']}"
if larp:
    settings["builds"]["larp"] = larp

settings_path.write_text(json.dumps(settings, indent=2) + "\n", encoding="utf-8")
print(f"Seeded {settings_path}")
PY
else
    echo "Keeping existing $settings"
fi

if [[ -f $project_dir/icon.png ]]; then
    cp -- "$project_dir/icon.png" "$data_home/icons/hicolor/256x256/apps/lucid.png"
    cp -- "$project_dir/icon.png" "$data_home/icons/lucid.png"
fi
if [[ -f $project_dir/icon.svg ]]; then
    mkdir -p -- "$data_home/icons/hicolor/scalable/apps"
    cp -- "$project_dir/icon.svg" "$data_home/icons/hicolor/scalable/apps/lucid.svg"
fi
rm -f -- "$data_home/icons/hicolor/256x256/apps/vi-launcher.png" "$data_home/icons/vi-launcher.png"

desktop=$data_home/applications/lucid.desktop
cat > "$desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Lucid
Comment=One launcher for LARP, LARP-AMD, VODKA, Kovak and future builds
Exec=$bin_dir/lucid
Path=$project_dir
Icon=lucid
Terminal=false
Categories=Game;
StartupNotify=true
EOF
rm -f -- "$data_home/applications/vi-launcher.desktop"

# The per-build entries this launcher replaces.
for old in larp larp-amd vodka; do
    old_desktop=$data_home/applications/$old.desktop
    if [[ -f $old_desktop ]] && grep -q "Downloads/Compressed" "$old_desktop"; then
        rm -- "$old_desktop"
        echo "Removed old entry $old_desktop"
    fi
done

command -v update-desktop-database >/dev/null && update-desktop-database "$data_home/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -f -t "$data_home/icons/hicolor" >/dev/null 2>&1 || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 --noincremental >/dev/null 2>&1 || true

echo "Installed $bin_dir/lucid"
echo "Menu entry: $desktop"
