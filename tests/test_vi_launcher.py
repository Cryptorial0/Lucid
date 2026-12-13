#!/usr/bin/env python3
"""Offline tests for the VI Launcher core. No window, no network, no game."""

import importlib.util
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

MODULE_PATH = Path(__file__).resolve().parents[1] / "vi_launcher.py"
SPEC = importlib.util.spec_from_file_location("vi_launcher", MODULE_PATH)
vl = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(vl)


BUILD = {
    "id": "test",
    "name": "TEST",
    "linux_dir": "linux",
    "prefix_default": "~/.local/share/test/pfx",
    "runner_env": "VODKA_RUNNER",
    "runners": ["proton", "wine"],
    "env": {"LARP_LINUX_DLSS_DIR": "~/.local/share/test/dlss"},
    "options": [
        {"key": "--console", "type": "arg-combo", "values": ["series-x", "series-s"], "default": "series-x"},
        {"key": "LARP_FRAME_RATE", "type": "env-combo", "values": ["60"], "default": "60"},
        {"key": "LARP_DISPLAY_MODE", "type": "env-check", "on": "borderless", "off": "", "default": False},
        {"key": "LARP_AMD_GLASS_PREPASS", "type": "env-check", "on": "", "off": "0", "default": True},
        {"key": "LARP_FSR_PATH", "type": "env-dir", "default": ""},
    ],
}


def values(**overrides):
    base = {
        "path": "/tmp/does-not-matter",
        "prefix": "~/.local/share/test/pfx",
        "proton": "",
        "runner": "proton",
        "options": {},
        "extra_args": "",
        "extra_env": "",
    }
    base.update(overrides)
    return base


class PathTests(unittest.TestCase):
    def test_expand_home(self):
        self.assertEqual(vl.expand_path("~/x"), Path.home() / "x")

    def test_human_size(self):
        self.assertEqual(vl.human_size(512), "512 B")
        self.assertEqual(vl.human_size(2048), "2.0 KB")

    def test_parse_extra_env(self):
        parsed = vl.parse_extra_env('# comment\nLARP_LOOP_SHAPE=1\n\nA="quoted value"\nBARE\n')
        self.assertEqual(parsed, {"LARP_LOOP_SHAPE": "1", "A": "quoted value"})


class RegistryTests(unittest.TestCase):
    def test_deep_merge_keeps_siblings(self):
        merged = vl.deep_merge({"a": 1, "b": {"c": 2, "d": 3}}, {"b": {"c": 9}})
        self.assertEqual(merged, {"a": 1, "b": {"c": 9, "d": 3}})

    def test_overlay_adds_build_and_overrides_field(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            defaults = tmp / "defaults.json"
            overlay = tmp / "overlay.json"
            defaults.write_text(json.dumps({"builds": {
                "a": {"id": "a", "name": "A", "order": 1, "path": "/a", "update": {"repo": "x/a"}},
            }}))
            overlay.write_text(json.dumps({"builds": {
                "a": {"path": "/moved"},
                "b": {"id": "b", "name": "B", "order": 2, "path": "/b"},
            }}))
            old_defaults, old_overlay = vl.DEFAULT_REGISTRY, vl.REGISTRY_PATH
            vl.DEFAULT_REGISTRY, vl.REGISTRY_PATH = defaults, overlay
            try:
                builds = vl.load_registry()
            finally:
                vl.DEFAULT_REGISTRY, vl.REGISTRY_PATH = old_defaults, old_overlay
            self.assertEqual([b["id"] for b in builds], ["a", "b"])
            self.assertEqual(builds[0]["path"], "/moved")
            self.assertEqual(builds[0]["update"]["repo"], "x/a")

    def test_default_registry_is_valid(self):
        data = json.loads(vl.DEFAULT_REGISTRY.read_text())
        for build_id, entry in data["builds"].items():
            self.assertEqual(entry["id"], build_id)
            self.assertTrue(entry["path"])
            self.assertIn("linux_dir", entry)
            for option in entry["options"]:
                self.assertIn(option["type"], {"arg-combo", "env-combo", "env-check", "env-dir", "env-text"})
                self.assertIn("key", option)


class BuildPlumbingTests(unittest.TestCase):
    def test_launch_command(self):
        cmd = vl.build_launch_command(BUILD, values(), "/games/GTAVI/", "--stream-budget 8000")
        self.assertEqual(
            cmd,
            ["/tmp/does-not-matter/linux/run.sh", "/games/GTAVI/", "--", "--console", "series-x", "--stream-budget", "8000"],
        )

    def test_launch_command_console_override(self):
        cmd = vl.build_launch_command(BUILD, values(options={"--console": "series-s"}), "/g", "")
        self.assertEqual(cmd[-2:], ["--console", "series-s"])

    def test_environment_shared_saves_and_options(self):
        saves = Path("/data/vi/saves")
        env = vl.build_environment(
            BUILD,
            values(
                options={"LARP_FRAME_RATE": "40", "LARP_AMD_GLASS_PREPASS": False},
                extra_env="LARP_LOOP_SHAPE=1",
            ),
            {},
            "/games/GTAVI/",
            "~/.local/share/test/pfx",
            "~/.local/share/Steam/Proton",
            saves,
        )
        self.assertEqual(env["LARP_LINUX_DATA"], str(saves))
        self.assertEqual(env["LARP_GAME_EXE"], "/games/GTAVI/")
        self.assertEqual(env["WINEPREFIX"], str(Path.home() / ".local/share/test/pfx"))
        self.assertEqual(env["PROTONPATH"], str(Path.home() / ".local/share/Steam/Proton"))
        self.assertEqual(env["VODKA_RUNNER"], "proton")
        self.assertEqual(env["LARP_FRAME_RATE"], "40")
        self.assertEqual(env["LARP_AMD_GLASS_PREPASS"], "0")
        self.assertEqual(env["LARP_LOOP_SHAPE"], "1")
        self.assertEqual(env["LARP_LINUX_DLSS_DIR"], str(Path.home() / ".local/share/test/dlss"))
        self.assertTrue(env["LARP_LINUX_LOG"].endswith("logs/test.log"))
        self.assertNotIn("LARP_DISPLAY_MODE", env)
        self.assertNotIn("LARP_UPSCALER", env)

    def test_environment_glass_default_and_borderless(self):
        env = vl.build_environment(
            BUILD, values(options={"LARP_DISPLAY_MODE": True}), {}, "/g", "", "", Path("/saves"),
        )
        self.assertEqual(env["LARP_DISPLAY_MODE"], "borderless")
        self.assertNotIn("LARP_AMD_GLASS_PREPASS", env)
        self.assertNotIn("PROTONPATH", env)

    def test_empty_option_values_are_dropped(self):
        env = vl.build_environment(
            BUILD, values(options={"LARP_FRAME_RATE": "", "LARP_FSR_PATH": ""}), {}, "/g", "", "", Path("/saves"),
        )
        self.assertNotIn("LARP_FRAME_RATE", env)
        self.assertNotIn("LARP_FSR_PATH", env)

    def test_version_from_file_and_installed_tag(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "BUILD.txt").write_text("LarpCity v1.3.0-linux - Linux/Proton (UPDATE)\n")
            build = {"id": "x", "path": str(root), "version": {"file": "BUILD.txt", "regex": r"v\d+\.\d+\.\d+"}}
            self.assertEqual(vl.build_version(build, {}), "v1.3.0")
            self.assertEqual(vl.build_version(build, {"installed_tag": "v1.3.1"}), "v1.3.1")
            self.assertEqual(vl.build_version(build, {"installed_tag": ""}), "v1.3.0")


class SaveTests(unittest.TestCase):
    def test_snapshot_prune_restore(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            saves = tmp / "saves"
            backups = tmp / "backups"
            (saves / "TITLE" / "saves").mkdir(parents=True)
            (saves / "TITLE" / "saves" / "profile.bin").write_bytes(b"original")

            first = vl.snapshot_saves(saves, backups, "larp")
            self.assertIsNotNone(first)
            self.assertTrue(first.is_file())

            (saves / "TITLE" / "saves" / "profile.bin").write_bytes(b"changed")
            (saves / "TITLE" / "saves" / "extra.bin").write_bytes(b"extra")

            vl.restore_saves(first, saves, backups, "larp")
            self.assertEqual((saves / "TITLE" / "saves" / "profile.bin").read_bytes(), b"original")
            # The pre-restore snapshot keeps the changed state.
            archives = sorted(backups.glob("*.tar.gz"))
            self.assertGreaterEqual(len(archives), 2)

            for _ in range(4):
                vl.snapshot_saves(saves, backups, "larp")
            removed = vl.prune_backups(backups, 2)
            self.assertEqual(len(list(backups.glob("*.tar.gz"))), 2)
            self.assertTrue(removed)

    def test_snapshot_skips_empty_saves(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "saves").mkdir()
            self.assertIsNone(vl.snapshot_saves(tmp / "saves", tmp / "backups", "x"))

    def test_migration_copies_saves_and_skips_logs(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            legacy = tmp / "legacy"
            (legacy / "TITLE" / "saves").mkdir(parents=True)
            (legacy / "TITLE" / "saves" / "profile.bin").write_bytes(b"save")
            (legacy / "stalls.log").write_text("noise")
            saves = tmp / "shared"
            imported = vl.migrate_legacy_saves(saves, [legacy])
            self.assertEqual(imported, [str(legacy)])
            self.assertTrue((saves / "TITLE" / "saves" / "profile.bin").is_file())
            self.assertFalse((saves / "stalls.log").exists())
            # Second run imports nothing and leaves the existing file alone.
            (saves / "TITLE" / "saves" / "profile.bin").write_bytes(b"newer")
            self.assertEqual(vl.migrate_legacy_saves(saves, [legacy]), [])
            self.assertEqual((saves / "TITLE" / "saves" / "profile.bin").read_bytes(), b"newer")


class UpdaterTests(unittest.TestCase):
    def test_match_asset_prefers_stable(self):
        releases = [
            {"tag_name": "v2", "prerelease": True, "assets": [{"name": "app-v2.zip"}]},
            {"tag_name": "v1", "prerelease": False, "assets": [{"name": "app-v1.zip"}, {"name": "app-v1-src.zip"}]},
        ]
        release, asset = vl.match_asset(releases, "app-v*.zip")
        self.assertEqual(release["tag_name"], "v1")
        self.assertEqual(asset["name"], "app-v1.zip")

    def test_match_asset_falls_back_to_prerelease(self):
        releases = [{"tag_name": "v2", "prerelease": True, "assets": [{"name": "app-v2.zip"}]}]
        release, asset = vl.match_asset(releases, "app-v*.zip")
        self.assertEqual(release["tag_name"], "v2")

    def test_match_asset_none(self):
        self.assertIsNone(vl.match_asset([{"assets": [{"name": "other.zip"}]}], "app-*.zip"))

    def test_archive_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertEqual(vl.archive_root(root), root)
            (root / "Larp").mkdir()
            self.assertEqual(vl.archive_root(root), root / "Larp")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "only").mkdir()
            self.assertEqual(vl.archive_root(root), root / "only")

    def test_is_preserved(self):
        patterns = ["bin/d3d12.dll", "*.ini"]
        self.assertTrue(vl.is_preserved("bin/d3d12.dll", patterns))
        self.assertTrue(vl.is_preserved("options.ini", patterns))
        self.assertFalse(vl.is_preserved("bin/other.dll", patterns))

    def test_should_update(self):
        self.assertTrue(vl.should_update("", "v1"))
        self.assertFalse(vl.should_update("v1", "v1"))
        self.assertTrue(vl.should_update("v1", "v2"))
        self.assertFalse(vl.should_update("v1", ""))


if __name__ == "__main__":
    unittest.main(verbosity=2)
