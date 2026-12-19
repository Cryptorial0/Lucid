# Lucid

One Rust + egui launcher for every Linux build of the Xbox Series compatibility
layer in use here: LARP, LARP-AMD, VODKA, Kovak and any fork added later.
Settings, options, update sources and preserved files live in the build
registry, so a new build is a JSON entry, not a code change.

Save files live in one directory shared by every build, with a timestamped
backup taken before each launch. A PortWatch VI tab tracks community mods, the
leaked exe status and takedown notices.

## Layout

```
~/Documents/GitHub/VI-Launcher/
  Cargo.toml, Cargo.lock      crate definition and pinned dependencies
  src/
    main.rs                   event loop, process supervision, actions
    model.rs                  registry, settings, env and command resolution
    portwatch.rs              PortWatch VI catalogue, tracker and mod installs
    saves.rs                  shared-save snapshots, prune, restore, migrate
    updater.rs                GitHub release check and install
    drpc.rs                   native Discord Rich Presence IPC
    util.rs                   dialogs, timestamps, sizes, shell helpers
    ui.rs                     egui window, splash, dialogs
  builds.default.json         build registry (embedded via include_str!)
  splash.png, launcher-bg.jpg, icon.png, icon.svg
  install.sh                  cargo build, binary and menu entry install

~/.config/vi-launcher/
  settings.json               game path, saves path, per-build settings and options
  builds.json                 optional registry overrides and extra builds

~/.local/share/vi-launcher/
  saves/                      the shared LARP_LINUX_DATA for every build
  backups/                    timestamps included in the file name
  logs/<build>.log            LARP_LINUX_LOG per build
  portwatch/snapshot.json     cached PortWatch VI data (30 minute TTL)
  portwatch/installed.json    files installed per mod and build
  portwatch/staging/          temporary download and extract folders
```

Build folders stay where they are (`~/Downloads/Compressed/Larp`,
`Larp-amd`, `Vodka` by default). The launcher never copies the layer itself,
only its own small state.

## Install

```bash
cd ~/Documents/GitHub/VI-Launcher
./install.sh
```

That builds the release binary, installs it to `~/.local/bin/lucid`,
seeds `~/.config/vi-launcher/settings.json` from `~/.config/larp/linux.env`
when it exists, installs the icon and writes
`~/.local/share/applications/lucid.desktop`. It also removes the old
`larp.desktop`, `larp-amd.desktop` and `vodka.desktop` entries that pointed at
the per-build launchers.

Run the tests with:

```bash
cargo test
```

## CLI

```bash
lucid --print-env larp     # resolved command and environment, then exit
lucid --launch             # start the current build after the window opens
lucid --help
```

## How a build is launched

For the selected build the launcher:

1. resolves the build folder and `linux/run.sh` from the registry and settings;
2. sets `LARP_LINUX_DATA` to the shared saves directory, `WINEPREFIX` to the
   build's prefix, `LARP_LINUX_LOG` to `~/.local/share/vi-launcher/logs/<id>.log`
   and then the registry's fixed env and the GUI options;
3. backs up the shared saves;
4. runs `linux/run.sh <game> -- <args>` and streams stdout and stderr;
5. closes the splash when the first present appears, or on exit.

Anything build-specific (Proton runner selection, CLI flags, env options) is
described by the registry entry. Options with type `arg-combo` become CLI
arguments after `--`; `arg-flag` switches add their key as a title argument
after a second `--` (for example `-skipToIIS` for the Skip intro option), so
the layer parses its own flags first. `env-combo`, `env-check`, `env-dir` and
`env-text` become environment variables.

## The registry

`builds.default.json` ships with the three builds and is embedded in the
binary. Fields per build:

| field | meaning |
| --- | --- |
| `path` | build folder, `~` allowed |
| `linux_dir` | folder holding `run.sh` and `setup.sh`, usually `linux` |
| `prefix_default` | default `WINEPREFIX` for this build |
| `portwatch` | PortWatch VI build id (`cnf`, `larp-amd`, `vodka`, empty for none) |
| `env` | fixed environment for this build (for example an AMD GPU hint) |
| `options` | GUI schema: `arg-combo`, `arg-flag`, `env-combo`, `env-check`, `env-dir`, `env-text` |
| `runner_env` / `runners` | optional Proton or Wine selector (VODKA uses `VODKA_RUNNER`) |
| `version` | `file` plus `regex` used to show the installed version |
| `update` | `repo`, `asset_glob`, `preserve` globs, `clear_cache` folders |

Overrides and new builds go in `~/.config/vi-launcher/builds.json`:

```json
{
  "builds": {
    "vodka": {"path": "/mnt/games/Vodka"},
    "vodka-nightly": {
      "id": "vodka-nightly",
      "name": "VODKA nightly",
      "order": 40,
      "path": "/mnt/games/Vodka-nightly",
      "linux_dir": "linux",
      "prefix_default": "~/.local/share/vodka-nightly/proton",
      "options": [
        {"key": "--console", "label": "Console", "type": "arg-combo",
         "values": ["series-x", "series-s"], "default": "series-x"},
        {"key": "LARP_FRAME_RATE", "label": "FPS", "type": "env-combo",
         "values": ["60", "40", "30"], "default": "60"}
      ],
      "update": {"repo": "owner/fork", "asset_glob": "*-linux-UPDATE.zip",
                 "preserve": ["bin/d3d12.dll"], "clear_cache": []},
      "version": {"file": "BUILD.txt", "regex": "v\\d+\\.\\d+\\.\\d+"}
    }
  }
}
```

The `Add Build...` button does the same thing for a fork that uses `larp.exe`
or `vodka.exe`: it picks the matching schema, asks for a display name and
writes the overlay entry.

## Saves and backups

Every build is pointed at `~/.local/share/vi-launcher/saves`, so a save made in
LARP is the same file VODKA reads. On first start the launcher copies saves
from `~/.local/share/larp/data` and `~/.local/share/vodka/data` into it and
leaves the old folders untouched.

Before each launch the saves are archived to
`~/.local/share/vi-launcher/backups/<build>-YYYYmmdd-HHMMSS.tar.gz`. The last
15 are kept (`backup_keep` in settings). `Restore...` lists them, takes a
pre-restore backup and unpacks the chosen one. `Backup Now` does the same
without launching.

Keep saves out of the build folders: the layer refuses a data directory inside
a checkout because of `.larp-root`.

## Updates

`Update Build` asks the build's GitHub repository for the newest release that
carries an asset matching `asset_glob` (stable releases first, prereleases as
a fallback), compares it with the installed version and, on confirmation,
downloads the zip, extracts it, merges it over the build folder and restores
the files matching `preserve`. `clear_cache` folders are emptied when an update
is installed. The installed tag is stored in settings, so a second check says
"already up to date".

## PortWatch

The tracker and mod catalogue come from `portwatch-vi.xyz` (the old
`portwatch.xyz` domain is expired). The launcher fetches `data/mods.json`,
`data/tracker.json` and `data/community.json` with `ureq` on a worker thread
and caches one snapshot for 30 minutes; a refresh failure keeps serving the
cached copy.

- The strip under the tabs shows the leaked exe status, the latest PortWatch
  headline, and any takedown or DMCA entry that names the selected build.
- The Mods tab lists the catalogue for the selected build's PortWatch id.
  Defaults in the registry are `cnf` for LARP (LarpCity), `larp-amd` for
  LARP-AMD and `vodka` for VODKA; Kovak has no PortWatch build id. Use
  `portwatch` in the registry or the PortWatch id field under Options to
  override it per machine.
- Install resolves the newest stable zip release asset from GitHub, extracts
  it under `vi-launcher/portwatch/staging`, shows the files and target folder
  (`<build>/mods` by default, the folder VODKA reads and `LARP_MODS_DIR` can
  point at), then copies them after confirmation. Files are recorded in
  `portwatch/installed.json`; Uninstall removes only those files. Releases
  without a zip asset or GitHub API rate limits end with an error and the
  repo link for a manual install.

## Notes

- Only one instance runs at a time (`launcher.lock`), and Stop sends SIGTERM to
  the whole Proton process group.
- Discord Rich Presence talks to the Discord IPC socket directly (no Python
  helper). It starts with the toggle and stops when the launcher closes.
- The launcher does not ship game files, layer binaries or SDK DLLs. Install
  the Microsoft shader compiler from the build's own `setup.sh
  --install-compiler` button when the build supports it.
- The GUI needs `curl`, `kdialog` or `zenity`, and `xdg-open` on PATH for
  updates, pickers and folder buttons.
