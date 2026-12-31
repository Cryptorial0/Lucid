# Lucid

Lucid is a Rust and egui launcher for Linux and Windows that manages GTA VI compatibility layers and native runtimes from one window. Supported builds, launch commands, options, download sources, and update rules are defined in a JSON registry (`builds.default.json`), so adding or updating build support is data-driven.

Save files live in a single shared directory across all builds, with automatic `.tar.gz` backups before gameplay launches. Built-in PortWatch VI views track live community compatibility rankings and install or remove mods per build.

## What it handles

- Downloads, installs, updates, and safely deletes supported builds on Linux and Windows.
- Opens a build's own built-in GUI launcher by default when it ships one, with a per-build toggle on Overview to skip straight into the game using Lucid's configured options.
- Shares one save directory across every build, migrating legacy save folders on first run and taking timestamped backups before launch with one-click restore.
- Displays the live PortWatch VI compatibility board (overall progress, rankings, FPS, testers, and takedown/DMCA notices) on startup.
- Downloads, previews, installs, and cleanly uninstalls community mods from PortWatch VI, tracking installed files per build.
- Lists the public servers of [AmericasM](https://americasm.tech), a separate multiplayer program, and opens the one you join in your installed copy (Windows only). The list is requested only while you use the Servers page; Lucid does not include or download AmericasM.
- Runs Discord Rich Presence over local IPC (Unix socket on Linux, named pipe on Windows) only while the game process is actively running.
- Updates itself atomically from GitHub Releases across the standalone Linux binary, Linux AppImage, and Windows `.exe`.

## Install

### Linux

Install the latest release binary, desktop entry, and icons for the current user:

```bash
curl -fsSL https://raw.githubusercontent.com/Cryptorial0/Lucid/main/install.sh | bash
```

This places the binary at `~/.local/bin/lucid` and creates `~/.local/share/applications/lucid.desktop`. Re-running `install.sh` keeps existing settings and saves intact.

You can also grab `lucid-linux-x86_64.AppImage` directly from the [Releases](https://github.com/Cryptorial0/Lucid/releases) page, mark it executable (`chmod +x`), and run it anywhere.

To build and install from a local source checkout instead:

```bash
git clone https://github.com/Cryptorial0/Lucid.git
cd Lucid
./install.sh
```

### Windows

Download `lucid-windows-x86_64.exe` from the [Releases](https://github.com/Cryptorial0/Lucid/releases) page and run it directly. No installer is required; `curl.exe` and PowerShell (both included with Windows 10 and 11) are used for release downloads and optional runtime setup scripts.

## Layout

Repository structure:

```text
Lucid/
  Cargo.toml, Cargo.lock          crate definition and pinned dependencies
  builds.default.json             embedded build registry
  assets/icons/                   embedded build icons
  icon.png, icon.svg, splash.png  window icon and launch splash assets
  install.sh                      Linux build/download installer and desktop entry setup
  .github/workflows/release.yml   Linux, AppImage, and Windows CI/CD release pipeline
  src/
    main.rs                       event loop, process supervision, actions
    model.rs                      registry, settings, env and command resolution
    ui.rs                         egui interface, tracker, mods, options, dialogs
    updater.rs                    GitHub/Gitea release checks, build downloads, self-updater
    portwatch.rs                  PortWatch VI data cache and mod installer
    saves.rs                      shared-save snapshots, pruning, restore, migration
    servers.rs                    AmericasM server list and join links
    drpc.rs                       Discord Rich Presence IPC client
    util.rs                       file dialogs, atomic JSON writes, OS helpers
    tests.rs                      unit and headless UI test suite
```

User config and data paths on Linux:

```text
~/.config/vi-launcher/
  settings.json                   game path, shared saves path, per-build settings
  builds.json                     optional registry overrides

~/.local/share/vi-launcher/
  saves/                          shared save folder passed to every build
  backups/                        rolling pre-launch and manual .tar.gz archives
  logs/<build-id>.log             per-build wrapper logs
  portwatch/snapshot.json         cached PortWatch VI data (30 minute TTL)
  portwatch/installed.json        recorded mod files per build
```

On Windows, config files live under `%APPDATA%\vi-launcher\` and data, saves, backups, and PortWatch cache live under `%LOCALAPPDATA%\vi-launcher\`.

## CLI

```bash
lucid --launch                 # launch the active build as soon as the window opens
lucid --print-env [build-id]   # print resolved paths, command, and environment, then exit
lucid --help
```

## Build launch flow

When you press Play on an installed build:

1. If the build ships its own GUI launcher and `Skip built-in launcher` is unchecked, Lucid opens that launcher directly without triggering save backups, the splash overlay, or Discord Rich Presence.
2. When launching the game directly (either because `Skip built-in launcher` is checked or the build has no separate GUI), Lucid verifies the configured game path (`game_scarlett_master.exe` or its folder) and takes a save snapshot if `Backup before launch` is enabled.
3. On Linux, wrapper builds run `<build>/<linux_dir>/run.sh` with Proton/Wine settings, shared save environment variables, and optional MangoHud variables; native Linux builds expand their `command` template directly.
4. On Windows, builds run their target `.exe` from the build root with native CLI arguments (`run <game_exe> --execute`), shared save directory variables, and auto-detected upscaler/shader folders (`fsr`, `dlss`, `streamline`, `xess`, `mfg`, `shader-replace`).
5. Stdout and stderr stream live into the collapsible output drawer (which stays hidden by default and opens automatically on errors).

`Dry run` executes the layer's import-binding/configuration check without starting gameplay.

## Adding or overriding builds

Use `Add build` in the bottom-left sidebar to link an already-installed local folder for any supported launcher, or to open a pre-filled GitHub issue suggesting a new launcher for Lucid to support.

Advanced local overrides can also be placed in `builds.json` inside the config folder:

```json
{
  "builds": {
    "example-build": {
      "path": "/mnt/games/CustomFolder"
    }
  }
}
```

Key fields supported in registry entries:

| Field | Purpose |
| --- | --- |
| `platforms` | Supported OS list (`["linux", "windows"]`, `["linux"]`, or `["windows"]`) |
| `path` | Default install directory (`~`, `$VAR`, and `%VAR%` supported) |
| `mods_dir` | Optional explicit mods directory when separate from `<path>/mods` |
| `linux_dir` / `exe_hint` | Linux wrapper subfolder (`run.sh`) and Windows executable relative path |
| `command` | Native command template (`{game}`, `{game_exe}`, `{saves_dir}`, `{dry_run}`) |
| `launcher_command` / `win_launcher_exe` | Optional built-in GUI launcher command or Windows executable |
| `options` | UI option controls (`arg-combo`, `arg-flag`, `env-combo`, `env-check`, `env-dir`, `env-text`, `cli-set`, `cli-check`) |
| `download` | Fresh-install release repo, asset globs (`asset_glob`, `win_asset_glob`), optional `base_repo` overlay, and `linux_wrapper_url` |
| `update` | Release updater repo/globs, `command` updater, `preserve` globs, and `clear_cache` / `win_clear_cache` paths |
| `installer` / `setup_command` / `win_setup_command` | Supervised shell or PowerShell commands for source builds and runtime dependency setup |
| `portwatch` | Build identifier on PortWatch VI for leaderboard highlights and mod filtering |
| `version` | Marker file(s) (`|`-separated fallbacks) and regex used to detect the installed version |

## Development

Run the full test suite (including headless UI layout tests):

```bash
cargo test --release
```

Notes on dependencies:
- Linux runtime tools used when present: `curl`, `xdg-open`, and `kdialog` or `zenity` for native folder/file pickers.
- Lucid does not ship game files, compatibility layer binaries, or proprietary upscaler/DirectX SDK DLLs.
