use crate::model::{self, Build, BuildValues};
use crate::updater;
use crate::util;
use crate::{saves, ui, Core, DEFAULT_REGISTRY};
use eframe::egui;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[test]
fn parse_github_repo_handles_urls() {
    assert_eq!(
        crate::parse_github_repo("https://github.com/wagnur/Project-Kovak"),
        Some("wagnur/Project-Kovak".to_string())
    );
    assert_eq!(
        crate::parse_github_repo("https://github.com/wagnur/Project-Kovak/"),
        Some("wagnur/Project-Kovak".to_string())
    );
    assert_eq!(
        crate::parse_github_repo("https://github.com/skuza-oss/vodka/releases"),
        Some("skuza-oss/vodka".to_string())
    );
    assert_eq!(
        crate::parse_github_repo("github.com/owner/repo.git"),
        Some("owner/repo".to_string())
    );
    assert_eq!(
        crate::parse_github_repo("git@github.com:owner/repo.git"),
        Some("owner/repo".to_string())
    );
    assert_eq!(
        crate::parse_github_repo("owner/repo"),
        Some("owner/repo".to_string())
    );
    assert_eq!(crate::parse_github_repo("not a url"), None);
}

fn temp(tag: &str) -> util::TempDir {
    util::TempDir::new(&format!("test-{tag}"))
}

fn sample_build() -> Build {
    serde_json::from_value(json!({
        "id": "test",
        "name": "TEST",
        "path": "/tmp/does-not-matter",
        "linux_dir": "linux",
        "prefix_default": "~/.local/share/test/pfx",
        "runner_env": "VODKA_RUNNER",
        "runners": ["proton", "wine"],
        "env": {"LARP_LINUX_DLSS_DIR": "~/.local/share/test/dlss"},
        "options": [
            {"key": "--console", "type": "arg-combo", "values": ["series-x", "series-s"], "default": "series-x"},
            {"key": "LARP_FRAME_RATE", "type": "env-combo", "values": ["60"], "default": "60"},
            {"key": "LARP_DISPLAY_MODE", "type": "env-check", "on": "borderless", "off": "", "default": false},
            {"key": "LARP_AMD_GLASS_PREPASS", "type": "env-check", "on": "", "off": "0", "default": true},
            {"key": "LARP_FSR_PATH", "type": "env-dir", "default": ""}
        ]
    }))
    .unwrap()
}

fn values(options: BTreeMap<String, Value>, extra_env: &str) -> BuildValues {
    BuildValues {
        path: String::new(),
        prefix: "~/.local/share/test/pfx".to_string(),
        proton: String::new(),
        runner: "proton".to_string(),
        options,
        extra_args: String::new(),
        extra_env: extra_env.to_string(),
        installed_tag: String::new(),
        portwatch_id: String::new(),
        skip_launcher: false,
    }
}

use std::collections::BTreeMap;

#[test]
fn expand_handles_home_and_variables() {
    assert_eq!(model::expand("~/x"), model::home_dir().join("x"));
    assert_eq!(
        model::expand("~\\Downloads\\Larp"),
        model::home_dir().join("Downloads").join("Larp")
    );
    std::env::set_var("VI_LAUNCHER_TEST_VAR", "value");
    assert_eq!(
        model::expand("$VI_LAUNCHER_TEST_VAR/y"),
        std::path::PathBuf::from("value/y")
    );
    assert_eq!(
        model::expand("%VI_LAUNCHER_TEST_VAR%/z"),
        std::path::PathBuf::from("value/z")
    );
}

#[test]
fn deep_merge_keeps_siblings() {
    let mut base = json!({"a": 1, "b": {"c": 2, "d": 3}});
    model::deep_merge(&mut base, &json!({"b": {"c": 9}}));
    assert_eq!(base, json!({"a": 1, "b": {"c": 9, "d": 3}}));
}

#[test]
fn registry_merges_overlay_and_adds_builds() {
    let temp = temp("registry");
    let overlay = temp.path.join("builds.json");
    fs::write(
        &overlay,
        r#"{
            "builds": {
                "larp": {"path": "/moved/larp"},
                "extra": {
                    "id": "extra", "name": "Extra", "order": 40,
                    "path": "/builds/extra", "linux_dir": "linux"
                }
            }
        }"#,
    )
    .unwrap();
    let registry = model::load_registry(DEFAULT_REGISTRY, &overlay);
    assert!(registry.warnings.is_empty(), "{:?}", registry.warnings);
    let ids: Vec<&str> = registry
        .builds
        .iter()
        .map(|build| build.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "larp",
            "larp-amd",
            "larp-more-better",
            "larp-sandwich-native",
            "vodka-continued",
            "tequila",
            "vodka-rdna",
            "extra",
            "kovak",
            "darner",
            "suspect",
            "coroq",
            "pengvin"
        ]
    );
    assert_eq!(
        registry
            .builds
            .iter()
            .find(|build| build.id == "larp")
            .unwrap()
            .path,
        "/moved/larp"
    );
    assert_eq!(
        registry
            .builds
            .iter()
            .find(|build| build.id == "larp")
            .unwrap()
            .update
            .repo,
        "https://git.larpcity.xyz/larpcity/larp"
    );
}

#[test]
fn default_registry_is_valid() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    assert!(registry.warnings.is_empty(), "{:?}", registry.warnings);
    assert_eq!(registry.builds.len(), 12);
    for build in &registry.builds {
        assert!(!build.path.is_empty());
        assert!(!build.linux_dir.is_empty());
        for option in &build.options {
            assert!([
                "arg-combo",
                "arg-flag",
                "env-combo",
                "env-check",
                "env-dir",
                "env-text",
                "cli-set",
                "cli-check"
            ]
            .contains(&option.kind.as_str()));
            assert!(!option.key.is_empty());
        }
    }
}

#[cfg(unix)]
#[test]
fn build_command_places_args_after_separator() {
    let build = sample_build();
    let mut options = BTreeMap::new();
    options.insert("--console".to_string(), Value::String("series-x".into()));
    let command = model::build_command(
        &build,
        &values(options, ""),
        "/games/GTAVI/",
        "--stream-budget 8000",
    );
    assert_eq!(
        command,
        vec![
            "/tmp/does-not-matter/linux/run.sh",
            "/games/GTAVI/",
            "--",
            "--console",
            "series-x",
            "--stream-budget",
            "8000"
        ]
    );
}

#[test]
fn native_command_substitutes_game_and_cli_options() {
    let build: Build = serde_json::from_value(json!({
        "id": "pengvin",
        "name": "PengVIn",
        "path": "~/.local/share/PengVIn/current",
        "command": "~/.local/share/PengVIn/current/pengvin run {dry_run} --game {game}",
        "options": [
            {"key": "-skipToIIS", "type": "arg-flag", "default": true},
            {"key": "display.output", "type": "cli-set", "values": ["", "2560x1440"], "default": ""},
            {"key": "display.fullscreen", "type": "cli-check", "on": "true", "off": ""}
        ]
    }))
    .unwrap();
    let mut options = BTreeMap::new();
    options.insert(
        "display.output".to_string(),
        Value::String("2560x1440".into()),
    );
    let command = model::build_command(
        &build,
        &values(options, ""),
        "/games/GTAVI/game_scarlett_master.exe",
        "",
    );
    let program = model::home_dir()
        .join(".local")
        .join("share")
        .join("PengVIn")
        .join("current")
        .join("pengvin")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        command,
        vec![
            program.clone(),
            "run".to_string(),
            "--game".to_string(),
            "/games/GTAVI".to_string(),
            "--set".to_string(),
            "display.output=2560x1440".to_string(),
            "--".to_string(),
            "-skipToIIS".to_string()
        ]
    );

    let dry = model::build_dry_command(&build, &BuildValues::default(), "/games/GTAVI/", "");
    assert_eq!(
        dry,
        vec![
            program,
            "run".to_string(),
            "--dry-run".to_string(),
            "--game".to_string(),
            "/games/GTAVI/".to_string(),
            "--".to_string(),
            "-skipToIIS".to_string()
        ]
    );

    let mut fullscreen = BTreeMap::new();
    fullscreen.insert("display.fullscreen".to_string(), Value::Bool(true));
    let command = model::build_command(&build, &values(fullscreen, ""), "/games/GTAVI/", "");
    assert!(command.contains(&"display.fullscreen=true".to_string()));
}

#[cfg(unix)]
#[test]
fn arg_flag_goes_after_title_separator() {
    let build: Build = serde_json::from_value(json!({
        "id": "test",
        "name": "TEST",
        "path": "/tmp/does-not-matter",
        "linux_dir": "linux",
        "options": [
            {"key": "--console", "type": "arg-combo", "values": ["series-x"], "default": "series-x"},
            {"key": "-skipToIIS", "type": "arg-flag", "default": true}
        ]
    }))
    .unwrap();
    let command = model::build_command(
        &build,
        &BuildValues::default(),
        "/games/GTAVI/",
        "--stream-budget 8000",
    );
    assert_eq!(
        command,
        vec![
            "/tmp/does-not-matter/linux/run.sh",
            "/games/GTAVI/",
            "--",
            "--console",
            "series-x",
            "--stream-budget",
            "8000",
            "--",
            "-skipToIIS"
        ]
    );
    let mut off = BuildValues::default();
    off.options
        .insert("-skipToIIS".to_string(), Value::Bool(false));
    let command = model::build_command(&build, &off, "/games/GTAVI/", "");
    assert_eq!(
        command,
        vec![
            "/tmp/does-not-matter/linux/run.sh",
            "/games/GTAVI/",
            "--",
            "--console",
            "series-x"
        ]
    );
}

#[test]
fn environment_has_shared_saves_and_options() {
    let build = sample_build();
    let mut options = BTreeMap::new();
    options.insert("LARP_FRAME_RATE".to_string(), Value::String("40".into()));
    options.insert("LARP_AMD_GLASS_PREPASS".to_string(), Value::Bool(false));
    let env = model::build_environment_for_os(
        &build,
        &values(options, "LARP_LOOP_SHAPE=1"),
        "/games/GTAVI/",
        "~/.local/share/test/pfx",
        "/opt/Proton",
        Path::new("/data/vi/saves"),
        Path::new("/data/vi/logs/test.log"),
        false,
    );
    assert_eq!(env["LARP_LINUX_DATA"], "/data/vi/saves");
    assert_eq!(env["LARP_GAME_EXE"], "/games/GTAVI/");
    assert_eq!(
        env["WINEPREFIX"],
        model::home_dir()
            .join(".local")
            .join("share")
            .join("test")
            .join("pfx")
            .to_string_lossy()
    );
    assert_eq!(env["PROTONPATH"], "/opt/Proton");
    assert_eq!(env["VODKA_RUNNER"], "proton");
    assert_eq!(env["LARP_FRAME_RATE"], "40");
    assert_eq!(env["LARP_AMD_GLASS_PREPASS"], "0");
    assert_eq!(env["LARP_LOOP_SHAPE"], "1");
    assert_eq!(
        env["LARP_LINUX_DLSS_DIR"],
        model::home_dir()
            .join(".local")
            .join("share")
            .join("test")
            .join("dlss")
            .to_string_lossy()
    );
    assert_eq!(env["LARP_LINUX_LOG"], "/data/vi/logs/test.log");
    assert!(!env.contains_key("LARP_DISPLAY_MODE"));
    assert!(!env.contains_key("LARP_UPSCALER"));
}

#[test]
fn option_defaults_and_empty_values() {
    let build = sample_build();
    let env = model::build_environment(
        &build,
        &values(BTreeMap::new(), ""),
        "/games/GTAVI/",
        "",
        "",
        Path::new("/saves"),
        Path::new("/logs/x.log"),
    );
    assert_eq!(env["LARP_FRAME_RATE"], "60");
    assert!(!env.contains_key("LARP_AMD_GLASS_PREPASS"));
    assert!(!env.contains_key("LARP_DISPLAY_MODE"));
    assert!(!env.contains_key("WINEPREFIX"));
    assert!(!env.contains_key("PROTONPATH"));

    let mut options = BTreeMap::new();
    options.insert("LARP_FRAME_RATE".to_string(), Value::String(String::new()));
    options.insert("LARP_FSR_PATH".to_string(), Value::String(String::new()));
    let env = model::build_environment(
        &build,
        &values(options, ""),
        "/games/GTAVI/",
        "",
        "",
        Path::new("/saves"),
        Path::new("/logs/x.log"),
    );
    assert!(!env.contains_key("LARP_FRAME_RATE"));
    assert!(!env.contains_key("LARP_FSR_PATH"));
}

#[test]
fn display_mode_check_uses_on_value() {
    let build = sample_build();
    let mut options = BTreeMap::new();
    options.insert("LARP_DISPLAY_MODE".to_string(), Value::Bool(true));
    let env = model::build_environment(
        &build,
        &values(options, ""),
        "/g",
        "",
        "",
        Path::new("/saves"),
        Path::new("/logs/x.log"),
    );
    assert_eq!(env["LARP_DISPLAY_MODE"], "borderless");
}

#[test]
fn tequila_options_match_launcher_schema() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let tequila = registry
        .builds
        .iter()
        .find(|build| build.id == "tequila")
        .unwrap();
    let option = |key: &str| {
        tequila
            .options
            .iter()
            .find(|option| option.key == key)
            .unwrap_or_else(|| panic!("missing {key}"))
    };
    let scale = option("LARP_UPSCALER_SCALE");
    assert!(scale.values.contains(&"0.667".to_string()));
    assert!(!scale.values.iter().any(|value| value == "quality"));
    assert_eq!(model::option_choice_label(scale, "0.667"), "quality");
    assert_eq!(
        model::option_choice_label(scale, "0.333"),
        "ultra performance"
    );
    assert!(option("LARP_SHARPENING")
        .values
        .contains(&"off".to_string()));
    assert!(option("LARP_FRAME_GENERATION")
        .values
        .contains(&"2x".to_string()));
    assert!(option("LARP_FRAME_GENERATOR")
        .values
        .contains(&"fsr".to_string()));
    assert_eq!(option("LARP_DISPLAY_MODE").on, "borderless");
    assert_eq!(option("LARP_DISPLAY_MODE").off, "windowed");
}

#[test]
fn runtime_folders_beside_build_are_exposed() {
    let temp = temp("runtime-env");
    let build_dir = temp.path.join("vodka");
    fs::create_dir_all(build_dir.join("fsr")).unwrap();
    fs::create_dir_all(build_dir.join("xess")).unwrap();
    fs::write(build_dir.join("fsr/amd_fidelityfx_loader_dx12.dll"), b"x").unwrap();
    fs::write(build_dir.join("xess/libxess.dll"), b"x").unwrap();
    let mut build = sample_build();
    build.path = build_dir.to_string_lossy().into_owned();
    let env = model::build_environment(
        &build,
        &values(BTreeMap::new(), ""),
        "/g",
        "",
        "",
        Path::new("/saves"),
        Path::new("/logs/x.log"),
    );
    assert_eq!(
        env["LARP_FSR_PATH"],
        build_dir.join("fsr").to_string_lossy()
    );
    assert_eq!(
        env["LARP_XESS_PATH"],
        build_dir.join("xess").to_string_lossy()
    );
    assert!(!env.contains_key("LARP_DLSS_PATH"));

    let mut options = BTreeMap::new();
    options.insert(
        "LARP_FSR_PATH".to_string(),
        Value::String("/custom/fsr".into()),
    );
    let env = model::build_environment(
        &build,
        &values(options, ""),
        "/g",
        "",
        "",
        Path::new("/saves"),
        Path::new("/logs/x.log"),
    );
    assert_eq!(env["LARP_FSR_PATH"], "/custom/fsr");
}

#[test]
fn version_comes_from_marker_or_installed_tag() {
    let temp = temp("version");
    fs::write(
        temp.path.join("BUILD.txt"),
        "LarpCity v1.3.0-linux - Linux/Proton (UPDATE)\n",
    )
    .unwrap();
    let build: Build = serde_json::from_value(json!({
        "id": "x",
        "path": temp.path.to_string_lossy(),
        "version": {"file": "BUILD.txt", "regex": "v\\d+\\.\\d+\\.\\d+"}
    }))
    .unwrap();
    let mut state = BuildValues::default();
    assert_eq!(model::build_version(&build, &state), "v1.3.0");
    state.installed_tag = "v1.3.1".to_string();
    assert_eq!(model::build_version(&build, &state), "v1.3.1");
}

#[test]
fn wildcard_matching() {
    assert!(util::wildcard_match(
        "*-linux-UPDATE.zip",
        "Larp-v1.3.1-linux-UPDATE.zip"
    ));
    assert!(util::wildcard_match("larp-amd-*.zip", "larp-amd-4.7.3.zip"));
    assert!(util::wildcard_match("vodka-win64.zip", "vodka-win64.zip"));
    assert!(!util::wildcard_match("*.zip", "notes.txt"));
    assert!(util::wildcard_match("bin/*.dll", "bin/d3d12.dll"));
    assert!(util::wildcard_match("bin/d3d12.dll", "bin/d3d12.dll"));
}

#[test]
fn shell_split_and_join() {
    assert_eq!(
        model::split_args("--stream-budget 8000 \"a b\" 'c d'"),
        vec!["--stream-budget", "8000", "a b", "c d"]
    );
    assert_eq!(
        model::split_args_for_os(r#"--log C:\Games\larp.log "C:\Program Files\Mods""#, true),
        vec!["--log", r"C:\Games\larp.log", r"C:\Program Files\Mods"]
    );
    assert_eq!(util::shell_quote("simple"), "simple");
    assert_eq!(util::shell_quote("a b"), "'a b'");
    assert_eq!(util::shell_quote("it's"), "'it'\\''s'");
}

#[test]
fn env_text_parsing() {
    let parsed =
        model::parse_env_text("# comment\nLARP_LOOP_SHAPE=1\n\nA=\"quoted value\"\nBARE\nC='x'\n");
    assert_eq!(parsed["LARP_LOOP_SHAPE"], "1");
    assert_eq!(parsed["A"], "quoted value");
    assert_eq!(parsed["C"], "x");
    assert!(!parsed.contains_key("BARE"));
}

#[test]
fn human_sizes() {
    assert_eq!(util::human_size(512), "512 B");
    assert_eq!(util::human_size(2048), "2.0 KB");
    assert_eq!(util::human_size(3 * 1024 * 1024), "3.0 MB");
}

#[test]
fn saves_snapshot_prune_restore() {
    let temp = temp("saves");
    let saves = temp.path.join("saves");
    let backups = temp.path.join("backups");
    fs::create_dir_all(saves.join("TITLE").join("saves")).unwrap();
    fs::write(saves.join("TITLE/saves/profile.bin"), b"original").unwrap();

    let first = saves::snapshot(&saves, &backups, "larp").unwrap().unwrap();
    assert!(first.is_file());

    fs::write(saves.join("TITLE/saves/profile.bin"), b"changed").unwrap();
    fs::write(saves.join("TITLE/saves/extra.bin"), b"extra").unwrap();

    let safety = saves::restore(&first, &saves, &backups, "larp").unwrap();
    assert!(safety.is_some());
    assert_eq!(
        fs::read(saves.join("TITLE/saves/profile.bin")).unwrap(),
        b"original"
    );
    assert!(fs::read_dir(&backups).unwrap().count() >= 2);

    for _ in 0..4 {
        saves::snapshot(&saves, &backups, "larp").unwrap();
    }
    let removed = saves::prune(&backups, 2);
    assert!(!removed.is_empty());
    assert_eq!(saves::list(&backups).len(), 2);
}

#[test]
fn empty_saves_have_no_snapshot() {
    let temp = temp("empty-saves");
    fs::create_dir_all(temp.path.join("saves")).unwrap();
    assert!(
        saves::snapshot(&temp.path.join("saves"), &temp.path.join("backups"), "x")
            .unwrap()
            .is_none()
    );
}

#[test]
fn migration_copies_and_skips_logs() {
    let temp = temp("migrate");
    let legacy = temp.path.join("legacy");
    fs::create_dir_all(legacy.join("TITLE").join("saves")).unwrap();
    fs::write(legacy.join("TITLE/saves/profile.bin"), b"save").unwrap();
    fs::write(legacy.join("stalls.log"), b"noise").unwrap();
    let saves = temp.path.join("shared");

    let imported = saves::migrate(&saves, std::slice::from_ref(&legacy));
    assert_eq!(imported, vec![legacy.display().to_string()]);
    assert!(saves.join("TITLE/saves/profile.bin").is_file());
    assert!(!saves.join("stalls.log").exists());

    fs::write(saves.join("TITLE/saves/profile.bin"), b"newer").unwrap();
    assert!(saves::migrate(&saves, &[legacy]).is_empty());
    assert_eq!(
        fs::read(saves.join("TITLE/saves/profile.bin")).unwrap(),
        b"newer"
    );
}

#[test]
fn updater_prefers_stable_releases() {
    let payload = r#"[
        {"tag_name": "v2", "prerelease": true, "assets": [{"name": "app-v2.zip", "browser_download_url": "u2"}]},
        {"tag_name": "v1", "prerelease": false, "assets": [
            {"name": "app-v1.zip", "browser_download_url": "u1"},
            {"name": "app-v1-src.zip", "browser_download_url": "us"}
        ]}
    ]"#;
    let (tag, asset) = updater::select_asset(payload, "app-v*.zip")
        .unwrap()
        .unwrap();
    assert_eq!(tag, "v1");
    assert_eq!(asset.name, "app-v1.zip");

    let payload = r#"[
        {"tag_name": "v2", "prerelease": true, "assets": [{"name": "app-v2.zip", "browser_download_url": "u2"}]}
    ]"#;
    let (tag, _) = updater::select_asset(payload, "app-v*.zip")
        .unwrap()
        .unwrap();
    assert_eq!(tag, "v2");

    assert!(updater::select_asset("[]", "app-*.zip").unwrap().is_none());
    let error = updater::select_asset(r#"{"message": "rate limited"}"#, "x").unwrap_err();
    assert!(error.contains("rate limited"));
}

#[test]
fn updater_archive_root() {
    let temp = temp("archive");
    assert_eq!(updater::archive_root(&temp.path), temp.path);
    fs::create_dir(temp.path.join("Larp")).unwrap();
    assert_eq!(updater::archive_root(&temp.path), temp.path.join("Larp"));
    fs::remove_dir(temp.path.join("Larp")).unwrap();
    fs::create_dir(temp.path.join("only")).unwrap();
    assert_eq!(updater::archive_root(&temp.path), temp.path.join("only"));
}

#[test]
fn updater_preserved_files() {
    let temp = temp("preserve");
    fs::create_dir_all(temp.path.join("bin")).unwrap();
    fs::write(temp.path.join("bin/d3d12.dll"), b"x").unwrap();
    fs::write(temp.path.join("bin/other.dll"), b"x").unwrap();
    fs::write(temp.path.join("options.ini"), b"x").unwrap();
    let found = updater::collect_preserved(
        &temp.path,
        &["bin/d3d12.dll".to_string(), "*.ini".to_string()],
    );
    let mut names: Vec<String> = found
        .iter()
        .map(|(relative, _)| relative.to_string_lossy().replace('\\', "/"))
        .collect();
    names.sort();
    assert_eq!(names, ["bin/d3d12.dll", "options.ini"]);
}

#[test]
fn update_comparison() {
    assert!(updater::should_update("", "v1"));
    assert!(!updater::should_update("v1", "v1"));
    assert!(!updater::should_update("0.8.1", "v0.8.1"));
    assert!(!updater::should_update("v1.3.0", "1.3.0"));
    assert!(updater::should_update("0.8.1", "v0.8.2"));
    assert!(updater::should_update("v1", "v2"));
    assert!(!updater::should_update("v1", ""));
    assert!(!updater::should_update("1.1.5", "vodka-continued-1.1.5"));
    assert!(updater::should_update("1.1.4", "vodka-continued-1.1.5"));
    assert!(!updater::should_update("1.1.6", "vodka-continued-1.1.5"));
    assert!(!updater::should_update("2026.12.23.01", "v2026.12.23.01"));
}

#[test]
fn lucid_self_update_version_compare() {
    assert!(!updater::self_should_update("1.0.0", "v1.0.0"));
    assert!(updater::self_should_update("1.0.0", "v1.0.1"));
    assert!(updater::self_should_update("1.0.0", "v1.1.0"));
    assert!(updater::self_should_update("1.0.9", "v1.0.10"));
    assert!(!updater::self_should_update("1.2.0", "v1.1.9"));
    assert!(updater::self_should_update("", "v1.0.0"));
    assert!(!updater::self_should_update("1.0.0", ""));
    assert!(updater::self_should_update("dev", "v1.0.0"));
    assert!(updater::matches_asset_glob(
        "lucid-linux-*|!*.AppImage",
        "lucid-linux-x86_64"
    ));
    assert!(!updater::matches_asset_glob(
        "lucid-linux-*|!*.AppImage",
        "lucid-linux-x86_64.AppImage"
    ));
    assert!(updater::matches_asset_glob(
        "lucid-linux-*.AppImage",
        "lucid-linux-x86_64.AppImage"
    ));
    assert!(updater::matches_asset_glob(
        "lucid-windows-*.exe",
        "lucid-windows-x86_64.exe"
    ));
}

#[cfg(unix)]
#[test]
fn self_update_installs_elf_atomically() {
    let temp = temp("self-install");
    let staging = temp.path.join("lucid.new");
    let target = temp.path.join("bin/lucid");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&staging, b"not elf").unwrap();
    let err = updater::install_self_binary(&staging, &target).unwrap_err();
    assert!(err.contains("not a Linux executable"));
    assert!(!target.exists());

    fs::write(&staging, b"\x7fELFfake-binary").unwrap();
    updater::install_self_binary(&staging, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"\x7fELFfake-binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(fs::metadata(&target).unwrap().permissions().mode() & 0o111 != 0);
    }
    assert!(!temp.path.join("bin/.lucid.update").exists());

    fs::write(&staging, b"\x7fELFnewer-binary").unwrap();
    updater::install_self_binary(&staging, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"\x7fELFnewer-binary");
}

#[cfg(windows)]
#[test]
fn self_update_installs_pe_atomically() {
    let temp = temp("self-install-win");
    let staging = temp.path.join("lucid.new");
    let target = temp.path.join("bin/lucid.exe");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&staging, b"not pe").unwrap();
    let err = updater::install_self_binary(&staging, &target).unwrap_err();
    assert!(err.contains("not a Windows executable"));
    assert!(!target.exists());

    fs::write(&staging, b"MZfake-binary").unwrap();
    updater::install_self_binary(&staging, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"MZfake-binary");

    fs::write(&staging, b"MZnewer-binary").unwrap();
    updater::install_self_binary(&staging, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"MZnewer-binary");
    assert!(target.with_extension("exe.old").is_file());
}

#[test]
fn build_download_refuses_existing_folder() {
    let temp = temp("download-dest");
    let dest = temp.path.join("Vodka");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("save.ini"), b"keep").unwrap();
    let err = updater::download_build("owner/repo", "*.tar.gz", "", &dest).unwrap_err();
    assert!(err.contains("already exists and is not empty"));
    assert_eq!(fs::read(dest.join("save.ini")).unwrap(), b"keep");
}

#[test]
fn release_api_url_handles_github_and_gitea() {
    assert_eq!(
        updater::release_api_url("skuza-oss/vodka").unwrap(),
        "https://api.github.com/repos/skuza-oss/vodka/releases?per_page=20"
    );
    assert_eq!(
        updater::release_api_url("https://github.com/Diegodevcpp/Kovak/").unwrap(),
        "https://api.github.com/repos/Diegodevcpp/Kovak/releases?per_page=20"
    );
    assert_eq!(
        updater::release_api_url("https://git.larpcity.xyz/larpcity/larp").unwrap(),
        "https://git.larpcity.xyz/api/v1/repos/larpcity/larp/releases?limit=20"
    );
    assert_eq!(
        updater::release_api_url("https://git.gtahub.st/github/iceboerg00--larp-amd/").unwrap(),
        "https://git.gtahub.st/api/v1/repos/github/iceboerg00--larp-amd/releases?limit=20"
    );
    assert_eq!(
        updater::release_api_url("git.gtahub.st/github/iceboerg00--larp-amd").unwrap(),
        "https://git.gtahub.st/api/v1/repos/github/iceboerg00--larp-amd/releases?limit=20"
    );
    assert!(updater::release_api_url("").is_err());
    assert!(updater::release_api_url("only-one").is_err());
    assert!(updater::release_api_url("https://git.gtahub.st/only-one").is_err());
}

#[test]
fn gitea_release_payload_selects_matching_asset() {
    let payload = r#"[
        {"tag_name": "v1.4-rc.2", "prerelease": true, "assets": [
            {"name": "larp-v1.4-linux-rc.2-linux-UPDATE.zip", "browser_download_url": "rc", "size": 10}
        ]},
        {"tag_name": "v1.3.1", "prerelease": false, "assets": [
            {"name": "larp-v1.3.1-linux-linux-FULL.zip", "browser_download_url": "full", "size": 20},
            {"name": "larp-v1.3.1-linux-linux-UPDATE.zip", "browser_download_url": "update", "size": 5}
        ]}
    ]"#;
    let (tag, asset) = updater::select_asset(payload, "larp-*-linux-linux-UPDATE.zip")
        .unwrap()
        .unwrap();
    assert_eq!(tag, "v1.3.1");
    assert_eq!(asset.browser_download_url, "update");
}

#[test]
fn default_registry_has_live_release_sources() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let find = |id: &str| registry.builds.iter().find(|build| build.id == id).unwrap();
    let vc = find("vodka-continued");
    assert!(vc.download_available());
    assert_eq!(vc.download.repo, "https://git.gtahub.st/ClemEsBot1/vodka-continued");
    assert_eq!(vc.download.asset_glob, "vodka-continued-linux-x86_64.tar.gz");
    assert_eq!(vc.download.win_asset_glob, "vodka-continued-win64.zip");
    assert_eq!(vc.update.repo, "https://git.gtahub.st/ClemEsBot1/vodka-continued");
    assert_eq!(vc.update.asset_glob, "vodka-continued-linux-x86_64.tar.gz");
    assert_eq!(vc.update.win_asset_glob, "vodka-continued-win64.zip");
    assert_eq!(vc.exe_hint, "vodka-continued.exe");
    assert_eq!(vc.win_launcher_exe, "vodka-continued-launcher.exe");
    assert_eq!(vc.portwatch, "vodka-continued");
    assert_eq!(vc.runner_env.as_deref(), Some("VODKA_RUNNER"));
    assert!(!vc.hide_when_uninstalled);
    assert!(vc.supported_on_os("linux"));
    assert!(vc.supported_on_os("windows"));
    let tequila = find("tequila");
    assert!(tequila.hide_when_uninstalled);
    assert!(tequila.download_available());
    assert_eq!(tequila.download.repo, "recompdev/tequila");
    assert_eq!(tequila.download.asset_glob, "tequila-win64.zip");
    assert_eq!(
        tequila.download.linux_wrapper_url,
        "https://api.github.com/repos/recompdev/tequila/contents/linux"
    );
    assert_eq!(tequila.update.repo, "recompdev/tequila");
    assert_eq!(tequila.update.asset_glob, "tequila-win64.zip");
    assert_eq!(tequila.exe_hint, "tequila.exe");
    assert_eq!(tequila.win_launcher_exe, "tequila-launcher.exe");
    assert_eq!(tequila.portwatch, "recompdev-tequila");
    assert_eq!(tequila.runner_env.as_deref(), Some("TEQUILA_RUNNER"));
    assert!(tequila.supported_on_os("linux"));
    assert!(tequila.supported_on_os("windows"));
    assert!(registry.builds.iter().all(|b| b.id != "vodka"));
    let larp = find("larp");
    assert!(larp.download_available());
    assert_eq!(larp.download.repo, "https://git.larpcity.xyz/larpcity/larp");
    assert_eq!(larp.update.repo, "https://git.larpcity.xyz/larpcity/larp");
    let larp_amd = find("larp-amd");
    assert!(larp_amd.download_available());
    assert!(!larp_amd.download.linux_wrapper_url.is_empty());
    assert_eq!(
        larp_amd.update.repo,
        "https://git.gtahub.st/github/iceboerg00--larp-amd"
    );
    let lmp = find("larp-more-better");
    assert!(lmp.download_available());
    assert_eq!(lmp.download.repo, "larp-more-better/larp-more-better");
    assert_eq!(lmp.update.repo, "larp-more-better/larp-more-better");
    assert_eq!(lmp.exe_hint, "bin/larp.exe");
    assert_eq!(lmp.portwatch, "larp-more-better");
    assert!(lmp.supported_on_os("windows"));
    assert!(!lmp.supported_on_os("linux"));
    let lsn = find("larp-sandwich-native");
    assert!(lsn.download_available());
    assert_eq!(
        lsn.download.repo,
        "https://git.gtahub.st/MochaMishu/LarpSandwich_Native"
    );
    assert_eq!(lsn.download.asset_glob, "LarpSandwich-Native-*-win64.zip");
    assert_eq!(lsn.update.repo, lsn.download.repo);
    assert_eq!(lsn.exe_hint, "bin/hustler.exe");
    assert_eq!(lsn.win_launcher_exe, "LarpSandwich.exe");
    assert_eq!(lsn.win_game_exe, "bin/larp.exe");
    assert_eq!(lsn.data_mode, "portable");
    assert!(lsn.supported_on_os("windows"));
    assert!(!lsn.supported_on_os("linux"));
    let vodka_rdna = find("vodka-rdna");
    assert!(vodka_rdna.download_available());
    assert_eq!(
        vodka_rdna.download.repo,
        "https://git.gtahub.st/VGLALALA/vodka-rdna"
    );
    assert_eq!(
        vodka_rdna.download.base_repo,
        "https://git.gtahub.st/github/skuza-oss--vodka"
    );
    assert_eq!(vodka_rdna.download.base_asset_glob, "vodka-win64.zip");
    assert_eq!(
        vodka_rdna.update.repo,
        "https://git.gtahub.st/VGLALALA/vodka-rdna"
    );
    assert_eq!(vodka_rdna.portwatch, "vodka-rdna");
    assert!(vodka_rdna.supported_on_os("linux"));
    assert!(vodka_rdna.supported_on_os("windows"));
    let kovak = find("kovak");
    assert!(kovak.download_available());
    assert_eq!(kovak.update.repo, "Diegodevcpp/Kovak");
    assert_eq!(kovak.update.asset_glob, "kovak-win64.zip");
    assert_eq!(kovak.version.file, "CHANGELOG.md");
    let darner = find("darner");
    assert!(darner.download_available());
    assert_eq!(darner.download.repo, "https://git.gtahub.st/TrustNo1/Darner");
    assert_eq!(darner.download.asset_glob, "darner.exe");
    assert_eq!(darner.update.repo, darner.download.repo);
    assert_eq!(darner.exe_hint, "darner.exe");
    assert_eq!(darner.env_prefix(), "DARNER");
    assert_eq!(darner.data_mode, "isolated");
    assert!(darner.linux_proton);
    assert_eq!(darner.portwatch, "darner");
    assert!(darner.supported_on_os("windows"));
    assert!(darner.supported_on_os("linux"));
    let suspect = find("suspect");
    assert!(suspect.download_available());
    assert_eq!(suspect.download.repo, "DKSus17/Suspect");
    assert_eq!(suspect.download.asset_glob, "Suspect-Native-*.exe");
    assert_eq!(suspect.update.repo, "DKSus17/Suspect");
    assert_eq!(suspect.update.asset_glob, "Suspect-Native-*.exe");
    assert_eq!(suspect.exe_hint, "suspect-native.exe");
    assert_eq!(suspect.env_prefix(), "SUSPECT_NATIVE");
    assert_eq!(suspect.data_mode, "isolated");
    assert!(suspect.linux_proton);
    assert_eq!(suspect.portwatch, "suspect");
    assert!(suspect.supported_on_os("windows"));
    assert!(suspect.supported_on_os("linux"));
    let coroq = find("coroq");
    assert!(coroq.download_available());
    assert_eq!(coroq.download.repo, "https://git.gtahub.st/InternalEXE/coroq");
    assert_eq!(coroq.download.asset_glob, "Coroq-windows-x64.zip");
    assert_eq!(coroq.update.repo, coroq.download.repo);
    assert_eq!(coroq.exe_hint, "native/coroq-engine.exe");
    assert_eq!(coroq.win_launcher_exe, "Coroq.exe");
    assert_eq!(coroq.portwatch, "coroq");
    assert!(coroq.supported_on_os("windows"));
    assert!(!coroq.supported_on_os("linux"));
    let pengvin = find("pengvin");
    assert!(pengvin.update.repo.is_empty());
    assert!(!pengvin.update.command.is_empty());
    assert!(pengvin.update.command.contains("rad node connect"));
    assert!(pengvin.update.command.contains("pengvin\" update"));
    assert!(pengvin.has_update());
    assert!(pengvin.can_auto_install());
    assert_eq!(pengvin.portwatch, "pengvin");
    assert_eq!(pengvin.version.file, "channel");
    assert_eq!(pengvin.mods_dir, "~/.local/share/PengVIn/mods");
    assert_eq!(
        model::build_mods_dir(pengvin, &BuildValues::default()),
        model::home_dir()
            .join(".local")
            .join("share")
            .join("PengVIn")
            .join("mods")
    );
    assert!(pengvin.supported_on_os("linux"));
    assert!(!pengvin.supported_on_os("windows"));
}

#[test]
fn platform_support_filters_linux_and_windows_builds() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let linux_ids: Vec<&str> = registry
        .builds
        .iter()
        .filter(|b| b.supported_on_os("linux"))
        .map(|b| b.id.as_str())
        .collect();
    assert_eq!(
        linux_ids,
        [
            "larp",
            "larp-amd",
            "vodka-continued",
            "tequila",
            "vodka-rdna",
            "kovak",
            "darner",
            "suspect",
            "pengvin"
        ]
    );
    let win_ids: Vec<&str> = registry
        .builds
        .iter()
        .filter(|b| b.supported_on_os("windows"))
        .map(|b| b.id.as_str())
        .collect();
    assert_eq!(
        win_ids,
        [
            "larp",
            "larp-amd",
            "larp-more-better",
            "larp-sandwich-native",
            "vodka-continued",
            "tequila",
            "vodka-rdna",
            "kovak",
            "darner",
            "suspect",
            "coroq"
        ]
    );

    let temp = temp("platform-fallback");
    let cfg = temp.path.join("config");
    fs::create_dir_all(&cfg).unwrap();
    let unsupported = if cfg!(windows) {
        "pengvin"
    } else {
        "larp-more-better"
    };
    fs::write(
        cfg.join("settings.json"),
        serde_json::to_string(&json!({"current_build": unsupported})).unwrap(),
    )
    .unwrap();
    let core = Core::open(cfg, temp.path.join("data"), Vec::new(), false);
    assert_eq!(core.settings.current_build, "larp");
    assert_eq!(core.active_build().unwrap().id, "larp");
}

#[test]
fn windows_command_and_environment_match_native_cli() {
    let temp = temp("win-cli");
    let build_dir = temp.path.join("LarpMoreBetter");
    fs::create_dir_all(build_dir.join("bin").join("fsr")).unwrap();
    fs::create_dir_all(build_dir.join("bin").join("dlss")).unwrap();
    fs::create_dir_all(build_dir.join("bin").join("shader-replace")).unwrap();
    fs::write(build_dir.join("bin/larp.exe"), b"MZ").unwrap();
    fs::write(
        build_dir.join("bin/fsr/amd_fidelityfx_loader_dx12.dll"),
        b"MZ",
    )
    .unwrap();
    fs::write(build_dir.join("bin/dlss/nvngx_dlssd.dll"), b"MZ").unwrap();

    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let mut lmp = registry
        .builds
        .iter()
        .find(|b| b.id == "larp-more-better")
        .unwrap()
        .clone();
    lmp.path = build_dir.to_string_lossy().into_owned();

    let vals = BuildValues::default();
    let game_dir = temp.path.join("GTAVI");
    let expected_exe = game_dir
        .join("game_scarlett_master.exe")
        .to_string_lossy()
        .into_owned();
    let expected_larp = build_dir
        .join("bin")
        .join("larp.exe")
        .to_string_lossy()
        .into_owned();

    let play_cmd = model::build_command_for_os(
        &lmp,
        &vals,
        &game_dir.to_string_lossy(),
        "--stream-budget 8000",
        "",
        false,
        true,
    );
    assert_eq!(
        play_cmd,
        vec![
            expected_larp.clone(),
            "run".to_string(),
            expected_exe.clone(),
            "--execute".to_string(),
            "--console".to_string(),
            "series-x".to_string(),
            "--stream-budget".to_string(),
            "8000".to_string(),
            "--".to_string(),
            "-skipToIIS".to_string(),
        ]
    );

    let dry_cmd =
        model::build_command_for_os(&lmp, &vals, &game_dir.to_string_lossy(), "", "", true, true);
    assert_eq!(
        dry_cmd,
        vec![
            expected_larp,
            "run".to_string(),
            expected_exe,
            "--console".to_string(),
            "series-x".to_string(),
            "--".to_string(),
            "-skipToIIS".to_string(),
        ]
    );

    let saves = temp.path.join("saves");
    let log = temp.path.join("lmp.log");
    let env = model::build_environment_for_os(
        &lmp,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &saves,
        &log,
        true,
    );
    assert_eq!(env["LARP_DATA_DIR"], saves.to_string_lossy());
    assert!(!env.contains_key("LARP_LINUX_DATA"));
    assert!(!env.contains_key("LARP_LINUX_LOG"));
    assert!(!env.contains_key("WINEPREFIX"));
    assert!(!env.contains_key("PROTONPATH"));
    assert_eq!(
        env["LARP_FSR_PATH"],
        build_dir.join("bin").join("fsr").to_string_lossy()
    );
    assert_eq!(
        env["LARP_DLSS_PATH"],
        build_dir.join("bin").join("dlss").to_string_lossy()
    );
    assert_eq!(
        env["LARP_SHADER_REPLACE"],
        build_dir
            .join("bin")
            .join("shader-replace")
            .to_string_lossy()
    );

    let larp = registry
        .builds
        .iter()
        .find(|b| b.id == "larp")
        .unwrap();
    let larp_win_env = model::build_environment_for_os(
        larp,
        &BuildValues::default(),
        &game_dir.to_string_lossy(),
        "~/.local/share/larp/pfx",
        "/opt/proton",
        &saves,
        &log,
        true,
    );
    assert!(!larp_win_env.contains_key("LARP_LINUX_DLSS_DIR"));
    assert!(!larp_win_env.contains_key("LARP_LINUX_GPU"));
    assert!(!larp_win_env.contains_key("LARP_WINE_NO_SPARSE"));
    assert!(!larp_win_env.contains_key("WINEPREFIX"));
    assert!(!larp_win_env.contains_key("PROTONPATH"));
}

#[test]
fn multi_glob_and_version_fallbacks_work() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let mut lmp = registry
        .builds
        .iter()
        .find(|b| b.id == "larp-more-better")
        .unwrap()
        .clone();
    let glob = &lmp.download.asset_glob;
    assert!(updater::matches_asset_glob(
        glob,
        "larp-more-better-v0.6.3-universal.zip"
    ));
    assert!(updater::matches_asset_glob(
        glob,
        "LarpMoreBetter-0.7.0-experimental.zip"
    ));
    assert!(!updater::matches_asset_glob(
        glob,
        "LarpMoreBetter-0.7.0-hotfix2-dropin.zip"
    ));
    assert!(!updater::matches_asset_glob(
        glob,
        "LarpMoreBetter-0.8.1-dropin-from-0.8.0.zip"
    ));
    assert!(updater::matches_asset_glob(
        glob,
        "LarpMoreBetter-0.8.1.zip"
    ));
    assert!(!updater::matches_asset_glob(
        glob,
        "LarpMoreBetter-0.7.0.SHA256SUMS.txt"
    ));

    let temp = temp("lmp-ver");
    lmp.path = temp.path.to_string_lossy().into_owned();
    fs::write(
        temp.path.join("BUILD.txt"),
        "larp-more-better v0.6.3 for Windows x64\r\nversion=v0.6.3\r\n",
    )
    .unwrap();
    assert_eq!(
        model::build_version(&lmp, &BuildValues::default()),
        "v0.6.3"
    );

    fs::create_dir_all(temp.path.join("bin")).unwrap();
    fs::write(
        temp.path.join("bin/BUILD.txt"),
        "LarpMoreBetter 0.7.0-experimental for Windows x64\r\nversion=0.7.0-experimental\r\n",
    )
    .unwrap();
    assert_eq!(
        model::build_version(&lmp, &BuildValues::default()),
        "0.7.0-experimental"
    );

    let mut vrdna = registry
        .builds
        .iter()
        .find(|b| b.id == "vodka-rdna")
        .unwrap()
        .clone();
    vrdna.path = temp.path.to_string_lossy().into_owned();
    fs::write(
        temp.path.join("CHANGELOG.md"),
        "# Changelog\n\n## 1.5.0-pre.1 - upstream VODKA 0.8.1\n\n## 1.4.2\n",
    )
    .unwrap();
    assert_eq!(
        model::build_version(&vrdna, &BuildValues::default()),
        "1.5.0-pre.1"
    );
}

#[cfg(unix)]
#[test]
#[ignore = "live check of larp-more-better release API and vodka-rdna base+overlay install"]
fn live_verify_lmp_and_vodka_rdna() {
    use std::os::unix::fs::PermissionsExt;

    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let lmp = registry
        .builds
        .iter()
        .find(|b| b.id == "larp-more-better")
        .unwrap();
    let (lmp_tag, lmp_asset) =
        updater::check(&lmp.download.repo, lmp.download.effective_asset_glob())
            .expect("lmp check failed")
            .expect("no lmp asset matched");
    eprintln!(
        "[larp-more-better] matched tag={} asset={} ({} bytes)",
        lmp_tag, lmp_asset.name, lmp_asset.size
    );
    assert!(!lmp_asset.name.contains("dropin"));
    assert!(lmp_asset.name.ends_with(".zip"));

    let vrdna = registry
        .builds
        .iter()
        .find(|b| b.id == "vodka-rdna")
        .unwrap();
    let temp = temp("live-vrdna");
    let dest = temp.path.join("vodka-rdna");
    let tag = updater::download_build_spec(&vrdna.download, &dest)
        .expect("vodka-rdna download_build_spec failed");
    assert!(dest.join("vodka.exe").is_file(), "vodka.exe missing");
    assert!(
        dest.join("vodka-znver5.exe").is_file(),
        "vodka-znver5.exe missing (overlay did not apply)"
    );
    let has_dxil = fs::read_dir(dest.join("shader-replace"))
        .expect("shader-replace dir missing from base")
        .flatten()
        .any(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("dxil"))
                .unwrap_or(false)
        });
    assert!(has_dxil, "no .dxil shaders found in shader-replace");
    let run_sh = dest.join("linux/run.sh");
    assert!(run_sh.is_file(), "linux/run.sh missing");
    assert!(
        fs::metadata(&run_sh).unwrap().permissions().mode() & 0o111 != 0,
        "linux/run.sh not executable"
    );
    let vals = BuildValues {
        path: dest.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let detected = model::build_version(vrdna, &vals);
    assert!(!detected.is_empty(), "vodka-rdna version empty");
    let help = std::process::Command::new(&run_sh)
        .arg("--help")
        .current_dir(&dest)
        .output()
        .expect("run.sh --help failed to spawn");
    assert!(help.status.success(), "run.sh --help exited non-zero");
    eprintln!(
        "[vodka-rdna] OK tag={} detected_version={} dxil=true run.sh=--help ok",
        tag, detected
    );
}

#[cfg(unix)]
#[test]
#[ignore = "downloads and installs all 5 builds into isolated temp dirs"]
fn live_auto_install_all_five_builds() {
    use std::os::unix::fs::PermissionsExt;

    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    assert!(registry.warnings.is_empty(), "{:?}", registry.warnings);
    let temp = temp("live-install-all");
    let dummy_game = temp.path.join("dummy-game");
    fs::create_dir_all(&dummy_game).unwrap();

    for id in ["larp", "larp-amd", "tequila", "vodka-rdna", "kovak"] {
        let build = registry
            .builds
            .iter()
            .find(|b| b.id == id)
            .unwrap_or_else(|| panic!("missing build {id}"));
        let dest = temp.path.join(id);
        eprintln!(
            "[{id}] downloading from {} ({}) base={} wrapper={}",
            build.download.repo,
            build.download.asset_glob,
            build.download.base_repo,
            build.download.linux_wrapper_url
        );
        let tag = updater::download_build_spec(&build.download, &dest)
            .unwrap_or_else(|err| panic!("[{id}] download_build_spec failed: {err}"));
        assert!(!tag.is_empty(), "[{id}] empty tag");
        let values = model::BuildValues {
            path: dest.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(
            !model::build_missing(build, &values),
            "[{id}] build_missing returned true after install at {}",
            dest.display()
        );
        let run_sh = dest.join(&build.linux_dir).join("run.sh");
        let mode = fs::metadata(&run_sh).unwrap().permissions().mode();
        assert!(
            mode & 0o111 != 0,
            "[{id}] {} is not executable (mode {mode:o})",
            run_sh.display()
        );
        let detected_version = model::build_version(build, &values);
        assert!(
            !detected_version.is_empty(),
            "[{id}] build_version returned empty after install"
        );
        let help = std::process::Command::new(&run_sh)
            .arg("--help")
            .current_dir(&dest)
            .output()
            .unwrap_or_else(|err| {
                panic!("[{id}] failed to run {} --help: {err}", run_sh.display())
            });
        eprintln!(
            "[{id}] OK tag={tag} version={detected_version:?} run.sh --help status={}",
            help.status
        );
        assert!(
            help.status.success(),
            "[{id}] run.sh --help failed: stdout={} stderr={}",
            String::from_utf8_lossy(&help.stdout),
            String::from_utf8_lossy(&help.stderr)
        );
        let _ = fs::remove_dir_all(&dest);
    }

    // Isolated PengVIn auto-install test (short path so Radicle's control.sock
    // stays well below Linux's 108-byte UNIX_PATH_MAX).
    let pengvin = registry
        .builds
        .iter()
        .find(|b| b.id == "pengvin")
        .expect("missing pengvin build");
    let test_home = std::path::PathBuf::from(format!("/tmp/pv-t-{}", std::process::id()));
    let _ = fs::remove_dir_all(&test_home);
    let data_home = test_home.join(".local/share");
    let config_home = test_home.join(".config");
    let cache_home = test_home.join(".cache");
    fs::create_dir_all(&data_home).unwrap();
    fs::create_dir_all(&config_home).unwrap();
    fs::create_dir_all(&cache_home).unwrap();

    struct RadStopGuard(std::path::PathBuf);
    impl Drop for RadStopGuard {
        fn drop(&mut self) {
            let rad = self.0.join(".radicle/bin/rad");
            if rad.is_file() {
                let _ = std::process::Command::new(&rad)
                    .args(["node", "stop"])
                    .env("HOME", &self.0)
                    .env("RAD_HOME", self.0.join(".radicle"))
                    .output();
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _rad_guard = RadStopGuard(test_home.clone());

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let cargo_bin = "/home/cryptorial/.cargo/bin";
    let test_path = format!("{cargo_bin}:{orig_path}");
    eprintln!(
        "[pengvin] running isolated installer in {}",
        test_home.display()
    );
    let status = std::process::Command::new("sh")
        .args(["-c", pengvin.installer.trim()])
        .current_dir(&test_home)
        .env("HOME", &test_home)
        .env("XDG_DATA_HOME", &data_home)
        .env("XDG_CONFIG_HOME", &config_home)
        .env("XDG_CACHE_HOME", &cache_home)
        .env("CARGO_HOME", "/home/cryptorial/.cargo")
        .env("RUSTUP_HOME", "/home/cryptorial/.rustup")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("PATH", &test_path)
        .status()
        .expect("failed to launch pengvin installer");
    assert!(status.success(), "[pengvin] installer exited with {status}");

    let current_dir = data_home.join("PengVIn/current");
    let bin = current_dir.join("pengvin");
    assert!(
        bin.is_file(),
        "[pengvin] binary missing at {}",
        bin.display()
    );
    let mode = fs::metadata(&bin).unwrap().permissions().mode();
    assert!(mode & 0o111 != 0, "[pengvin] binary not executable");
    assert!(
        !cache_home.join("lucid-pengvin-src").exists(),
        "[pengvin] temp clone dir was not cleaned up"
    );
    let ver_out = std::process::Command::new(&bin)
        .arg("--version")
        .output()
        .expect("failed to run pengvin --version");
    assert!(ver_out.status.success(), "[pengvin] --version failed");
    let values = model::BuildValues {
        path: current_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let detected = model::build_version(pengvin, &values);
    assert_eq!(
        detected.len(),
        7,
        "[pengvin] unexpected version {detected:?}"
    );
    eprintln!(
        "[pengvin] OK version={detected} cli={}",
        String::from_utf8_lossy(&ver_out.stdout).trim()
    );
}

#[test]
fn pengvin_version_extracts_short_commit() {
    let temp = temp("pengvin-version");
    fs::write(
        temp.path.join("channel"),
        "main bd66bedcb0c35edd55cee7e90a3a0a9e207dce47\n",
    )
    .unwrap();
    let build = model::Build {
        path: temp.path.to_string_lossy().into_owned(),
        version: model::VersionSpec {
            file: "channel".to_string(),
            regex: r"main\s+([0-9a-f]{7})".to_string(),
        },
        ..Default::default()
    };
    let state = model::BuildValues::default();
    assert_eq!(model::build_version(&build, &state), "bd66bed");

    fs::write(temp.path.join("CHANGELOG.md"), "## v1.3.0\n").unwrap();
    let plain = model::Build {
        path: temp.path.to_string_lossy().into_owned(),
        version: model::VersionSpec {
            file: "CHANGELOG.md".to_string(),
            regex: r"v\d+\.\d+\.\d+".to_string(),
        },
        ..Default::default()
    };
    assert_eq!(model::build_version(&plain, &state), "v1.3.0");
}

#[test]
fn core_loads_registry_and_shared_saves() {
    let temp = temp("core");
    let legacy = temp.path.join("legacy");
    fs::create_dir_all(legacy.join("7952987A").join("saves")).unwrap();
    fs::write(legacy.join("7952987A/saves/profile.bin"), b"save").unwrap();

    let core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        vec![legacy],
        false,
    );
    assert_eq!(core.builds.len(), 12);
    assert_eq!(core.settings.current_build, "larp");
    assert!(core
        .saves_dir()
        .join("7952987A/saves/profile.bin")
        .is_file());
    assert!(core.settings.migrated);
    assert!(core.settings_path().is_file());
}

#[test]
fn core_builds_environment_for_each_build() {
    let temp = temp("core-env");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    core.settings.game_path = "/games/GTAVI/".to_string();
    for build in &core.builds {
        let env = core.environment(build);
        let prefix = build.env_prefix();
        let direct_proton = build.uses_direct_proton(cfg!(windows));
        let data_key = if cfg!(windows) || direct_proton {
            format!("{prefix}_DATA_DIR")
        } else {
            format!("{prefix}_LINUX_DATA")
        };
        let expected_data = model::effective_build_data_dir(
            build,
            &core.values(&build.id),
            &core.saves_dir(),
            cfg!(windows),
        );
        let expected_data_str = if direct_proton {
            model::to_wine_path(&expected_data)
        } else {
            expected_data.to_string_lossy().into_owned()
        };
        assert_eq!(env[&data_key], expected_data_str);
        if !cfg!(windows) && !direct_proton {
            let expected_log = std::path::Path::new("logs")
                .join(format!("{}.log", build.id))
                .to_string_lossy()
                .into_owned();
            assert!(env[&format!("{prefix}_LINUX_LOG")].ends_with(&expected_log));
        }
        assert!(env.contains_key(&format!("{prefix}_GAME_EXE")));
    }
}

#[test]
fn kovak_uses_kovak_environment() {
    let temp = temp("kovak-env");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    core.settings.game_path = "/games/GTAVI/".to_string();
    let kovak = core
        .builds
        .iter()
        .find(|build| build.id == "kovak")
        .unwrap();
    assert_eq!(kovak.env_prefix(), "KOVAK");
    assert_eq!(kovak.runner_env.as_deref(), Some("KOVAK_RUNNER"));
    let env = core.environment(kovak);
    let data_key = if cfg!(windows) {
        "KOVAK_DATA_DIR"
    } else {
        "KOVAK_LINUX_DATA"
    };
    assert_eq!(
        env[data_key],
        temp.path.join("data").join("saves").to_string_lossy()
    );
    assert!(env.contains_key("KOVAK_GAME_EXE"));
    assert!(!env.contains_key("LARP_LINUX_DATA"));
    assert!(!env.contains_key("LARP_DATA_DIR"));
}

#[test]
fn ui_lays_out_without_a_window() {
    let temp = temp("ui");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    assert_eq!(state.page, ui::Page::Tracker);
    assert!(!state.log_open);
    state.page = ui::Page::Build;
    state.meta = Some(ui::BuildMeta {
        version: "v1.3.0".to_string(),
        path: "/tmp/build".to_string(),
        run_missing: false,
        supports_install: false,
        has_update: true,
        native: false,
    });
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(940.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));

    state.tab = ui::Tab::Options;
    state.log_open = true;
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.tab = ui::Tab::Saves;
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.tab = ui::Tab::Play;
    state.log_open = false;

    state.splash = true;
    state.splash_started = Some(std::time::Instant::now());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.splash = false;

    state.restore_entries = saves::list(&core.backups_dir);
    state.restore_open = true;
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.restore_open = false;

    state.pending_update = Some(updater::UpdateInfo {
        build_id: "larp".to_string(),
        build_name: "LARP".to_string(),
        tag: "v1.3.1".to_string(),
        installed: "v1.3.0".to_string(),
        asset_name: "Larp-v1.3.1-linux-UPDATE.zip".to_string(),
        asset_size: 1234,
        asset_url: "https://example.invalid".to_string(),
    });
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.pending_update = None;

    state.pending_self_update = Some(updater::SelfUpdateInfo {
        tag: "v1.0.1".to_string(),
        installed: "1.0.0".to_string(),
        asset_name: "lucid-linux-x86_64".to_string(),
        asset_size: 2048,
        asset_url: "https://example.invalid".to_string(),
    });
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.pending_self_update = None;

    state.download_prompt = Some("vodka".to_string());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.download_prompt = None;

    state.downloading_build = Some("vodka".to_string());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.downloading_build = None;

    state.install_prompt = Some("pengvin".to_string());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.install_prompt = None;

    state.installing_build = Some("pengvin".to_string());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.installing_build = None;

    state.updating_build = Some("pengvin".to_string());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.updating_build = None;

    state.delete_prompt = Some("vodka".to_string());
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
    state.delete_prompt = None;

    state.deleting_build = Some("vodka".to_string());
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
    state.deleting_build = None;

    assert_eq!(state.status, "Ready");
}

#[test]
fn ui_settings_tab_renders() {
    let temp = temp("ui-settings");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    assert_eq!(state.page, ui::Page::Tracker);
    assert!(!state.log_open);
    state.page = ui::Page::Build;
    state.page = ui::Page::Settings;
    state.sidebar_collapsed = false;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(940.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));

    state.sidebar_collapsed = true;
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));
}

#[test]
fn ui_mods_tab_renders() {
    let temp = temp("ui-mods");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    core.settings.current_build = "vodka".to_string();
    let snapshot = crate::portwatch::parse_snapshot(
        r#"{"updated": "2026-12-17T10:25:36.837Z", "testers": 218, "mods": [
            {"id": "vice-patch", "name": "Vice Patch", "repo": "HexAbyss/vice-patch", "category": "fixes",
             "gh": {"description": "Fixes and small additions for GTA VI on Vodka", "stars": 7, "licence": "MIT",
                    "pushedAt": "2026-12-17T08:45:06Z", "release": {"tag": "v0.1.0-alpha", "at": "2026-12-17T08:45:06Z"}},
             "works": [{"build": "vodka", "name": "vodka", "yes": 1, "n": 1, "dev": true}]}
        ]}"#,
        r#"{"updated": "2026-12-17T09:17:29Z", "exe": {"status": "released", "releasedAt": "2026-11-23T14:36:00Z"},
            "news": [{"id": "n1", "date": "2026-12-11", "category": "Takedown", "title": "Take-Two notice", "dek": "Cloudflare notice"}],
            "nukedBuilds": [], "dmca": []}"#,
        r#"{"updated": "2026-12-17T10:00:00Z", "builds": {}}"#,
        util::now_epoch(),
    )
    .unwrap();
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    assert_eq!(state.page, ui::Page::Tracker);
    assert!(!state.log_open);
    state.page = ui::Page::Build;
    state.portwatch = Some(snapshot);
    state.tab = ui::Tab::Mods;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1100.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));

    state.install_plan = Some(crate::portwatch::InstallPlan {
        mod_id: "vice-patch".to_string(),
        name: "Vice Patch".to_string(),
        repo: "HexAbyss/vice-patch".to_string(),
        tag: "v0.1.0-alpha".to_string(),
        asset_name: "vice-patch.zip".to_string(),
        asset_size: 2048,
        staging: temp.path.join("staging"),
        content: temp.path.join("content"),
        files: vec!["vice-patch.asi".to_string()],
        build_id: "vodka".to_string(),
        target: temp.path.join("mods"),
    });
    state.install_target = temp.path.join("mods").to_string_lossy().into_owned();
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
}

#[test]
fn ui_tracker_tab_renders() {
    let temp = temp("ui-tracker");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    core.settings.current_build = "vodka".to_string();
    let snapshot = crate::portwatch::parse_snapshot(
        r#"{"updated": "2026-12-17T10:25:36Z", "testers": 218, "mods": []}"#,
        r#"{"updated": "2026-12-17T09:17:29Z", "exe": {"status": "released", "releasedAt": "2026-11-23T14:36:00Z"},
            "news": [], "nukedBuilds": [], "dmca": [],
            "efforts": [
                {"id": "vodka", "name": "vodka", "repo": "skuza-oss/vodka", "branch": "main",
                 "tier": "tracked", "gpu": ["NVIDIA", "AMD"], "approach": "Compatibility layer",
                 "target": "GTA VI only", "summary": "Open source compatibility layer.",
                 "highlights": [], "blockers": [],
                 "gta": {"loads": 1, "boots": 1, "menu": 1, "world": 1, "playable": 1, "fps": 29},
                 "stats": {"stars": 13000, "forks": 100, "openIssues": 5}},
                {"id": "pengvin", "name": "PengVIn", "repo": null, "branch": "main",
                 "tier": "tracked", "gpu": [], "approach": "Native", "target": "GTA VI only",
                 "summary": "Native Linux runtime.", "highlights": [], "blockers": [],
                 "gta": {"loads": 1, "boots": 1, "menu": 1, "world": 1, "playable": 1, "fps": 34},
                 "stats": {"stars": 0, "forks": 0, "openIssues": 0}}
            ]}"#,
        r#"{"updated": "2026-12-17T10:00:00Z", "builds": {
            "vodka": {"name": "vodka", "status": "testing", "testers": 753, "fpsRange": [28.1, 29.6], "lab": {"score": 93.4, "reached": "playable", "playable": true}},
            "pengvin": {"name": "PengVIn", "status": "testing", "testers": 91, "fpsRange": [31.9, 36.2], "lab": {"score": 97.8, "reached": "playable", "playable": true}, "byOs": {"Linux": {"reports": 73, "fps": 32}}}
        }}"#,
        util::now_epoch(),
    )
    .unwrap();
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    assert_eq!(state.page, ui::Page::Tracker);
    assert!(!state.log_open);
    state.portwatch = Some(snapshot);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1100.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input.clone(), |ctx| ui::draw(ctx, &mut core, &mut state));

    state.tracker_mine_only = true;
    state.tracker_query = "vodka".to_string();
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
}

#[test]
fn prune_with_fewer_backups_than_keep_does_not_panic() {
    let temp = temp("prune-few");
    let saves = temp.path.join("saves");
    let backups = temp.path.join("backups");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("file.bin"), b"x").unwrap();
    saves::snapshot(&saves, &backups, "larp").unwrap();
    assert!(saves::prune(&backups, 15).is_empty());
    assert_eq!(saves::list(&backups).len(), 1);
    assert!(saves::prune(&backups, 0).is_empty());
}

#[test]
fn ui_alerts_render() {
    let temp = temp("ui-alert");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    assert_eq!(state.page, ui::Page::Tracker);
    assert!(!state.log_open);
    state.page = ui::Page::Build;
    state.alert = Some(ui::Alert {
        title: "Test".to_string(),
        text: "Something happened".to_string(),
        action: None,
    });
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(940.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
    assert!(state.alert.is_some());
}

/// Exercises the exact Play path (backup, env, spawn, supervisor) with the
/// wrapper's own `--dry-run`, which loads the title and stops after import
/// binding. No gameplay is started. Skipped when the build or game is missing.
#[test]
fn play_path_dry_run_does_not_crash() {
    let temp = util::TempDir::new("test-play");
    let core = crate::Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let Some(build) = core
        .builds
        .iter()
        .find(|build| build.id == "tequila")
        .cloned()
    else {
        eprintln!("tequila build missing; skipping");
        return;
    };
    let run_sh = model::build_linux_dir(&build, &core.values(&build.id)).join("run.sh");
    let game = "/mnt/KingstonSSD/Games/GTAVI/";
    if !run_sh.is_file() || !std::path::Path::new(game).is_dir() {
        eprintln!("run.sh or game folder missing; skipping");
        return;
    }

    let mut core = core;
    core.settings.game_path = game.to_string();
    let env = core.environment(&build);
    let mut cmd = core.command(&build);
    cmd.insert(1, "--dry-run".to_string());

    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = egui::Context::default();
    let pid = std::sync::Arc::new(std::sync::Mutex::new(None));
    crate::spawn_run(cmd, env, false, tx, ctx, pid).expect("spawn_run failed");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_secs(30)) {
            Ok(crate::Event::RunFinished(code)) => {
                eprintln!("dry-run finished with code {code:?}");
                return;
            }
            Ok(crate::Event::Log(line)) => eprintln!("[dry-run] {line}"),
            Ok(_) => {}
            Err(_) => panic!("timed out waiting for dry-run to finish"),
        }
    }
    panic!("dry-run did not finish within 180s");
}

#[cfg(unix)]
#[test]
fn pengvin_auto_install_and_spawn_process() {
    let temp = temp("auto-install");
    let core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let pengvin = core
        .builds
        .iter()
        .find(|b| b.id == "pengvin")
        .expect("pengvin build missing");
    assert!(pengvin.can_auto_install());
    assert!(pengvin.install_available());

    let custom = model::Build {
        installer: "echo ok".to_string(),
        ..Default::default()
    };
    assert!(custom.can_auto_install());
    assert!(custom.install_available());

    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = egui::Context::default();
    let pid = std::sync::Arc::new(std::sync::Mutex::new(None));
    crate::spawn_process(
        vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo installer-line".to_string(),
        ],
        std::collections::BTreeMap::new(),
        Some(temp.path.clone()),
        false,
        tx,
        ctx,
        pid.clone(),
        |code| crate::Event::InstallFinished {
            build_id: "pengvin".to_string(),
            code,
        },
    )
    .expect("spawn_process failed");

    let mut saw_log = false;
    let mut finished_code = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(crate::Event::Log(line)) if line == "installer-line" => saw_log = true,
            Ok(crate::Event::InstallFinished { build_id, code }) => {
                assert_eq!(build_id, "pengvin");
                finished_code = code;
                break;
            }
            Ok(_) => {}
            Err(_) => panic!("timed out waiting for spawn_process"),
        }
    }
    assert!(saw_log);
    assert_eq!(finished_code, Some(0));
    assert!(pid.lock().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn drpc_sets_and_clears_activity_over_ipc() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let ctx = egui::Context::default();
    let state = ui::UiState::new(&ctx);
    assert!(!state.game_running);
    assert!(!state.drpc_active);

    let sock_path = std::path::PathBuf::from(format!(
        "/tmp/lucid-drpc-{}-{}.sock",
        std::process::id(),
        util::now_nanos()
    ));
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();

    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let read_frame = |conn: &mut std::os::unix::net::UnixStream| -> (u32, Value) {
            let mut hdr = [0u8; 8];
            conn.read_exact(&mut hdr).unwrap();
            let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
            let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
            let mut body = vec![0u8; len];
            conn.read_exact(&mut body).unwrap();
            (op, serde_json::from_slice(&body).unwrap())
        };
        let write_frame = |conn: &mut std::os::unix::net::UnixStream, op: u32, val: &Value| {
            let body = serde_json::to_vec(val).unwrap();
            conn.write_all(&op.to_le_bytes()).unwrap();
            conn.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
            conn.write_all(&body).unwrap();
        };

        let (op0, hs) = read_frame(&mut conn);
        assert_eq!(op0, 0);
        assert_eq!(hs["client_id"], "12345");
        write_frame(&mut conn, 1, &json!({"cmd": "DISPATCH", "evt": "READY"}));

        let (op1, set_act) = read_frame(&mut conn);
        assert_eq!(op1, 1);
        assert_eq!(set_act["cmd"], "SET_ACTIVITY");
        assert_eq!(set_act["args"]["pid"], 4242);
        assert_eq!(
            set_act["args"]["activity"]["details"],
            "Grand Theft Auto VI"
        );
        assert_eq!(set_act["args"]["activity"]["state"], "PengVIn");
        write_frame(&mut conn, 1, &json!({"cmd": "SET_ACTIVITY", "data": {}}));

        let (op2, clear_act) = read_frame(&mut conn);
        assert_eq!(op2, 1);
        assert_eq!(clear_act["cmd"], "SET_ACTIVITY");
        assert_eq!(clear_act["args"]["pid"], 4242);
        assert!(clear_act["args"]["activity"].is_null());

        let (op3, _) = read_frame(&mut conn);
        assert_eq!(op3, 2);
    });

    let mut stream =
        crate::drpc::connect_and_set(&sock_path, "12345", "Grand Theft Auto VI", "PengVIn", 4242)
            .unwrap();
    crate::drpc::clear_and_close(&mut stream, 4242);
    drop(stream);
    server.join().unwrap();
    let _ = fs::remove_file(&sock_path);
}

#[test]
fn delete_build_files_validates_and_removes_safely() {
    let temp = temp("delete-build");
    let home = temp.path.join("home");
    let saves = temp.path.join("data").join("saves");
    let game_dir = temp.path.join("games").join("GTAVI");
    let build_dir = temp.path.join("builds").join("vodka");
    let sibling_dir = temp.path.join("builds").join("larp");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&saves).unwrap();
    fs::create_dir_all(&game_dir).unwrap();
    fs::create_dir_all(&build_dir).unwrap();
    fs::create_dir_all(&sibling_dir).unwrap();
    fs::write(build_dir.join("vodka.exe"), b"MZ").unwrap();
    fs::write(sibling_dir.join("larp.exe"), b"MZ").unwrap();
    fs::write(saves.join("save.bin"), b"keep").unwrap();

    let game_str = game_dir.to_string_lossy().into_owned();
    assert!(model::validate_delete_target(&home, &home, &saves, &game_str).is_err());
    assert!(model::validate_delete_target(&saves, &home, &saves, &game_str).is_err());
    assert!(model::validate_delete_target(&game_dir, &home, &saves, &game_str).is_err());
    assert!(model::validate_delete_target(&temp.path, &home, &saves, &game_str).is_err());

    let removed = model::delete_build_files(&build_dir, &home, &saves, &game_str).unwrap();
    assert_eq!(removed, vec![build_dir.clone()]);
    assert!(!build_dir.exists());
    assert!(sibling_dir.join("larp.exe").is_file());
    assert!(saves.join("save.bin").is_file());
}

#[cfg(unix)]
#[test]
fn delete_build_files_handles_pengvin_current_symlink() {
    let temp = temp("delete-symlink");
    let home = temp.path.join("home");
    let saves = temp.path.join("saves");
    let pv_root = temp.path.join("PengVIn");
    let version_dir = pv_root.join("versions").join("abc1234");
    let pv_saves = pv_root.join("saves");
    let current = pv_root.join("current");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&saves).unwrap();
    fs::create_dir_all(&version_dir).unwrap();
    fs::create_dir_all(&pv_saves).unwrap();
    fs::write(version_dir.join("pengvin"), b"bin").unwrap();
    fs::write(pv_saves.join("slot.bin"), b"keep").unwrap();
    std::os::unix::fs::symlink(&version_dir, &current).unwrap();

    let removed = model::delete_build_files(&current, &home, &saves, "").unwrap();
    assert_eq!(removed.len(), 2);
    assert!(fs::symlink_metadata(&current).is_err());
    assert!(!version_dir.exists());
    assert!(pv_saves.join("slot.bin").is_file());
}

#[test]
fn gui_launcher_commands_and_default_skip_launcher() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let find = |id: &str| registry.builds.iter().find(|b| b.id == id).unwrap();
    let default_vals = BuildValues::default();
    assert!(!default_vals.skip_launcher);

    let pengvin = find("pengvin");
    assert!(pengvin.has_gui_launcher_for_os(false));
    assert_eq!(
        pengvin.gui_launcher_command_for_os(&default_vals, false),
        Some(vec![
            model::home_dir()
                .join(".local")
                .join("share")
                .join("PengVIn")
                .join("current")
                .join("pengvin")
                .to_string_lossy()
                .into_owned(),
            "gui".to_string(),
        ])
    );

    for (id, expected_exe) in [
        ("larp-more-better", "larp-launcher.exe"),
        ("larp-sandwich-native", "LarpSandwich.exe"),
        ("tequila", "tequila-launcher.exe"),
        ("vodka-rdna", "vodka-launcher.exe"),
        ("kovak", "kovak-launcher.exe"),
        ("coroq", "Coroq.exe"),
    ] {
        let build = find(id);
        assert!(build.has_gui_launcher_for_os(true), "{id}");
        assert!(!build.has_gui_launcher_for_os(false), "{id}");
        assert_eq!(
            build.gui_launcher_command_for_os(&default_vals, true),
            Some(vec![model::build_path(build, &default_vals)
                .join(expected_exe)
                .to_string_lossy()
                .into_owned()])
        );
        assert_eq!(build.gui_launcher_command_for_os(&default_vals, false), None);
    }

    for id in ["larp", "larp-amd", "darner", "suspect"] {
        let build = find(id);
        assert!(!build.has_gui_launcher_for_os(false));
        assert!(!build.has_gui_launcher_for_os(true));
        assert_eq!(build.gui_launcher_command_for_os(&default_vals, true), None);
    }
}

#[test]
fn detects_existing_lmb_cache_dir_without_picking_empty_dirs() {
    let temp = temp("lmb-cache");
    let build_root = temp.path.join("LarpMoreBetter");
    let local_data = temp.path.join("LocalAppData");
    let empty_portable = build_root.join("cache-v080-a");
    let managed_v07 = local_data.join("larp-more-better").join("cache-v07");
    let managed_v080 = local_data.join("larp-more-better").join("cache-v080-a");
    fs::create_dir_all(&empty_portable).unwrap();
    fs::create_dir_all(&managed_v07).unwrap();
    fs::write(managed_v07.join("pipeline.bin"), b"ok").unwrap();

    assert_eq!(
        model::detect_lmb_cache_dir(&build_root, &local_data),
        Some(managed_v07)
    );

    fs::create_dir_all(&managed_v080).unwrap();
    fs::write(managed_v080.join("pipeline.bin"), b"newer").unwrap();
    assert_eq!(
        model::detect_lmb_cache_dir(&build_root, &local_data),
        Some(managed_v080)
    );

    fs::write(empty_portable.join("pipeline.bin"), b"portable").unwrap();
    assert_eq!(
        model::detect_lmb_cache_dir(&build_root, &local_data),
        Some(empty_portable)
    );
}

#[test]
fn suggest_launcher_issue_url_and_detect_template() {
    let url = crate::suggest_launcher_issue_url("https://github.com/owner/cool-port");
    assert!(url.starts_with("https://github.com/Cryptorial0/Lucid/issues/new?title="));
    assert!(url.contains("owner%2Fcool-port"));
    assert!(url.contains("https%3A%2F%2Fgithub.com%2Fowner%2Fcool-port"));

    let temp = temp("detect-template");
    let pv = temp.path.join("PengVIn/current");
    fs::create_dir_all(&pv).unwrap();
    fs::write(pv.join("pengvin"), b"bin").unwrap();
    assert_eq!(crate::detect_template(&pv), "pengvin");

    let lmb = temp.path.join("LarpMoreBetter");
    fs::create_dir_all(lmb.join("bin")).unwrap();
    fs::write(lmb.join("bin/larp.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&lmb), "larp-more-better");

    let darner = temp.path.join("Darner");
    fs::create_dir_all(&darner).unwrap();
    fs::write(darner.join("darner.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&darner), "darner");

    let suspect = temp.path.join("Suspect");
    fs::create_dir_all(&suspect).unwrap();
    fs::write(suspect.join("suspect-native.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&suspect), "suspect");

    let coroq = temp.path.join("Coroq");
    fs::create_dir_all(coroq.join("native")).unwrap();
    fs::write(coroq.join("Coroq.exe"), b"MZ").unwrap();
    fs::write(coroq.join("native").join("coroq-engine.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&coroq), "coroq");

    let tequila = temp.path.join("Tequila");
    fs::create_dir_all(&tequila).unwrap();
    fs::write(tequila.join("tequila.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&tequila), "tequila");

    let vc = temp.path.join("VodkaContinued");
    fs::create_dir_all(&vc).unwrap();
    fs::write(vc.join("vodka-continued.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&vc), "vodka-continued");

    let legacy_vodka = temp.path.join("Vodka");
    fs::create_dir_all(&legacy_vodka).unwrap();
    fs::write(legacy_vodka.join("vodka.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&legacy_vodka), "vodka-continued");

    let lsn = temp.path.join("LarpSandwichNative");
    fs::create_dir_all(lsn.join("bin")).unwrap();
    fs::write(lsn.join("LarpSandwich.exe"), b"MZ").unwrap();
    fs::write(lsn.join("bin/hustler.exe"), b"MZ").unwrap();
    fs::write(lsn.join("bin/hustler_game.dll"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&lsn), "larp-sandwich-native");

    let unknown = temp.path.join("RandomApp");
    fs::create_dir_all(&unknown).unwrap();
    fs::write(unknown.join("app.exe"), b"MZ").unwrap();
    assert_eq!(crate::detect_template(&unknown), "");
}

#[test]
fn core_removes_custom_overlay_build() {
    let temp = temp("remove-overlay");
    let cfg = temp.path.join("config");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("builds.json"),
        serde_json::to_string_pretty(&json!({
            "builds": {
                "my-fork": {
                    "id": "my-fork",
                    "name": "My Fork",
                    "path": "/tmp/my-fork",
                    "linux_dir": "linux"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let mut core = Core::open(cfg, temp.path.join("data"), Vec::new(), false);
    assert!(core.builds.iter().any(|b| b.id == "my-fork"));
    assert!(core.remove_overlay_build("my-fork").unwrap());
    assert!(!core.builds.iter().any(|b| b.id == "my-fork"));
    assert!(!core.remove_overlay_build("my-fork").unwrap());
}

#[test]
fn darner_settings_saves_and_shaders_contract() {
    let temp = temp("darner-contract");
    let build_dir = temp.path.join("Darner");
    let game_dir = temp.path.join("GTAVI");
    let data_root = temp.path.join("data");
    let saves_dir = data_root.join("saves");
    let log_path = data_root.join("logs").join("darner.log");
    fs::create_dir_all(&build_dir).unwrap();
    fs::write(build_dir.join("darner.exe"), b"MZ").unwrap();

    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let mut darner = registry
        .builds
        .iter()
        .find(|b| b.id == "darner")
        .unwrap()
        .clone();
    darner.path = build_dir.to_string_lossy().into_owned();

    let vals = BuildValues::default();
    let expected_exe = game_dir
        .join("game_scarlett_master.exe")
        .to_string_lossy()
        .into_owned();
    let expected_darner = build_dir.join("darner.exe").to_string_lossy().into_owned();

    let play_cmd = model::build_command_for_os(
        &darner,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        false,
        true,
    );
    assert_eq!(
        play_cmd,
        vec![
            expected_darner.clone(),
            "run".to_string(),
            expected_exe.clone(),
            "--execute".to_string(),
            "--".to_string(),
            "-skipToIIS".to_string(),
        ]
    );

    let mut s_vals = BuildValues::default();
    s_vals
        .options
        .insert("--console".to_string(), Value::String("series-s".into()));
    s_vals
        .options
        .insert("DARNER_FRAME_RATE".to_string(), Value::String("120".into()));
    s_vals.options.insert(
        "DARNER_DISPLAY_MODE".to_string(),
        Value::String("borderless".into()),
    );
    let series_s_cmd = model::build_command_for_os(
        &darner,
        &s_vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        false,
        true,
    );
    assert_eq!(
        series_s_cmd,
        vec![
            expected_darner.clone(),
            "run".to_string(),
            expected_exe.clone(),
            "--execute".to_string(),
            "--console".to_string(),
            "series-s".to_string(),
            "--".to_string(),
            "-skipToIIS".to_string(),
        ]
    );

    let dry_cmd = model::build_command_for_os(
        &darner,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        true,
        true,
    );
    assert_eq!(
        dry_cmd,
        vec![
            expected_darner,
            "run".to_string(),
            expected_exe.clone(),
            "--".to_string(),
            "-skipToIIS".to_string(),
        ]
    );

    let default_env = model::build_environment_for_os(
        &darner,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &saves_dir,
        &log_path,
        true,
    );
    assert_eq!(
        default_env["DARNER_DATA_DIR"],
        data_root
            .join("build-data")
            .join("darner")
            .to_string_lossy()
    );
    assert_ne!(default_env["DARNER_DATA_DIR"], saves_dir.to_string_lossy());
    assert_eq!(default_env["DARNER_GAME_EXE"], expected_exe);
    assert_eq!(default_env["DARNER_GAME_DIR"], game_dir.to_string_lossy());
    assert!(!default_env.contains_key("DARNER_FRAME_RATE"));
    assert!(!default_env.contains_key("DARNER_DISPLAY_MODE"));

    let override_env = model::build_environment_for_os(
        &darner,
        &s_vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &saves_dir,
        &log_path,
        true,
    );
    assert_eq!(override_env["DARNER_FRAME_RATE"], "120");
    assert_eq!(override_env["DARNER_DISPLAY_MODE"], "borderless");
    assert!(darner.win_setup_command.contains("get-dlss"));
    assert!(darner.win_setup_command.contains("get-fsr"));

    let local_data = temp.path.join("LocalAppData");
    let portable_cache = build_dir.join("cache-next");
    fs::create_dir_all(&portable_cache).unwrap();
    fs::write(portable_cache.join("pipeline.bin"), b"ok").unwrap();
    assert_eq!(
        model::detect_darner_cache_dir(&build_dir, &local_data),
        Some(portable_cache)
    );
    fs::create_dir_all(local_data.join("darner").join("cache-next")).unwrap();
    assert_eq!(model::detect_darner_cache_dir(&build_dir, &local_data), None);
}

#[test]
fn larp_sandwich_native_settings_saves_and_shaders_contract() {
    let temp = temp("lsn-contract");
    let build_dir = temp.path.join("LarpSandwichNative");
    let game_dir = temp.path.join("GTAVI");
    let saves_dir = temp.path.join("data").join("saves");
    let log_path = temp.path.join("data").join("logs").join("lsn.log");
    fs::create_dir_all(build_dir.join("bin").join("dlss")).unwrap();
    fs::create_dir_all(build_dir.join("bin").join("xess")).unwrap();
    fs::create_dir_all(build_dir.join("mods")).unwrap();
    fs::write(build_dir.join("LarpSandwich.exe"), b"MZ").unwrap();
    fs::write(build_dir.join("bin").join("hustler.exe"), b"MZ").unwrap();
    fs::write(build_dir.join("bin").join("larp.exe"), b"MZ").unwrap();
    fs::write(build_dir.join("bin").join("dlss").join("nvngx_dlss.dll"), b"MZ").unwrap();
    fs::write(build_dir.join("bin").join("xess").join("libxess_fg.dll"), b"MZ").unwrap();

    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let mut lsn = registry
        .builds
        .iter()
        .find(|b| b.id == "larp-sandwich-native")
        .unwrap()
        .clone();
    lsn.path = build_dir.to_string_lossy().into_owned();
    let vals = BuildValues::default();

    assert_eq!(
        model::build_program_for_os(&lsn, &vals, true),
        build_dir.join("bin").join("hustler.exe")
    );
    assert_eq!(
        lsn.gui_launcher_command_for_os(&vals, true),
        Some(vec![build_dir
            .join("LarpSandwich.exe")
            .to_string_lossy()
            .into_owned()])
    );

    let play_cmd = model::build_command_for_os(
        &lsn,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        false,
        true,
    );
    assert_eq!(
        play_cmd,
        vec![
            build_dir
                .join("bin")
                .join("larp.exe")
                .to_string_lossy()
                .into_owned(),
            "-skipToIIS".to_string(),
        ]
    );

    let dry_cmd = model::build_command_for_os(
        &lsn,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        true,
        true,
    );
    assert_eq!(
        dry_cmd,
        vec![
            build_dir
                .join("bin")
                .join("hustler.exe")
                .to_string_lossy()
                .into_owned(),
            "run".to_string(),
            game_dir
                .join("game_scarlett_master.exe")
                .to_string_lossy()
                .into_owned(),
            "--".to_string(),
            "-skipToIIS".to_string(),
        ]
    );

    let default_env = model::build_environment_for_os(
        &lsn,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &saves_dir,
        &log_path,
        true,
    );
    assert_eq!(default_env["LARP_DATA_DIR"], build_dir.join("data").to_string_lossy());
    assert_eq!(default_env["LARP_GAME_DIR"], game_dir.to_string_lossy());
    assert_eq!(
        default_env["LARP_CACHE_DIR"],
        build_dir.join("cache").to_string_lossy()
    );
    assert_eq!(
        default_env["LARP_MODS_DIR"],
        build_dir.join("mods").to_string_lossy()
    );
    assert_eq!(
        default_env["LARP_DLSS_PATH"],
        build_dir.join("bin").join("dlss").to_string_lossy()
    );
    assert_eq!(
        default_env["LARP_XESS_PATH"],
        build_dir.join("bin").join("xess").to_string_lossy()
    );
    assert!(!default_env.contains_key("LARP_DISPLAY_MODE"));
    assert!(!default_env.contains_key("LARP_CONSOLE"));

    let custom_cache = temp.path.join("fast-nvme-cache");
    fs::write(
        build_dir.join("launcher-settings.json"),
        serde_json::to_string(&json!({
            "CacheDir": custom_cache.to_string_lossy(),
            "Console": "series-s",
            "Resolution": "3440x1440"
        }))
        .unwrap(),
    )
    .unwrap();
    let inherited_env = model::build_environment_for_os(
        &lsn,
        &vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &saves_dir,
        &log_path,
        true,
    );
    assert_eq!(inherited_env["LARP_CACHE_DIR"], custom_cache.to_string_lossy());
    assert_eq!(inherited_env["LARP_CONSOLE"], "series-s");
    assert_eq!(inherited_env["LARP_RESOLUTION"], "3440x1440");

    let mut override_vals = BuildValues::default();
    override_vals
        .options
        .insert("LARP_CONSOLE".to_string(), Value::String("series-x".into()));
    override_vals
        .options
        .insert("LARP_RESOLUTION".to_string(), Value::String("2560x1440".into()));
    let override_env = model::build_environment_for_os(
        &lsn,
        &override_vals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &saves_dir,
        &log_path,
        true,
    );
    assert_eq!(override_env["LARP_CONSOLE"], "series-x");
    assert_eq!(override_env["LARP_RESOLUTION"], "2560x1440");
}

#[test]
fn isolated_and_portable_data_dirs_share_saves_keep_settings_separate_and_survive_delete() {
    let temp = temp("isolated-saves");
    let home = temp.path.join("home");
    let shared = temp.path.join("data").join("saves");
    let darner_data = temp.path.join("data").join("build-data").join("darner");
    let lsn_dir = temp.path.join("builds").join("LarpSandwichNative");
    let darner_legacy = temp.path.join("LocalAppData").join("darner").join("data");

    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(shared.join("7952987A").join("saves")).unwrap();
    fs::write(shared.join("7952987A").join("saves").join("slot1.bin"), b"s1").unwrap();
    fs::write(shared.join("7952987A").join("settings.ini"), b"foreign=1\n").unwrap();

    fs::create_dir_all(lsn_dir.join("data").join("7952987A").join("saves")).unwrap();
    fs::create_dir_all(lsn_dir.join("data").join("7952987A").join("storage")).unwrap();
    fs::write(
        lsn_dir.join("data").join("7952987A").join("saves").join("slot2.bin"),
        b"s2",
    )
    .unwrap();
    fs::write(
        lsn_dir
            .join("data")
            .join("7952987A")
            .join("storage")
            .join("profile.dat"),
        b"prof",
    )
    .unwrap();
    fs::write(
        lsn_dir.join("data").join("7952987A").join("settings.ini"),
        b"lsn=1\n",
    )
    .unwrap();

    fs::create_dir_all(darner_legacy.join("7952987A").join("saves")).unwrap();
    fs::write(
        darner_legacy.join("7952987A").join("saves").join("slot3.bin"),
        b"s3",
    )
    .unwrap();
    fs::write(
        darner_legacy.join("7952987A").join("settings.ini"),
        b"darner_f1=1\n",
    )
    .unwrap();
    fs::write(
        darner_legacy.join("7952987A").join("menu_style.ini"),
        b"DARNER_MENU_LAYOUT=left\n",
    )
    .unwrap();

    saves::prepare_isolated_data_dir(&lsn_dir.join("data"), &shared, None).unwrap();
    saves::prepare_isolated_data_dir(&darner_data, &shared, Some(&darner_legacy)).unwrap();

    for root in [&shared, &lsn_dir.join("data"), &darner_data] {
        assert_eq!(
            fs::read(root.join("7952987A").join("saves").join("slot1.bin")).unwrap(),
            b"s1"
        );
        assert_eq!(
            fs::read(root.join("7952987A").join("saves").join("slot2.bin")).unwrap(),
            b"s2"
        );
        assert_eq!(
            fs::read(root.join("7952987A").join("saves").join("slot3.bin")).unwrap(),
            b"s3"
        );
        assert_eq!(
            fs::read(root.join("7952987A").join("storage").join("profile.dat")).unwrap(),
            b"prof"
        );
    }

    fs::write(
        lsn_dir.join("data").join("7952987A").join("saves").join("slot4.bin"),
        b"s4",
    )
    .unwrap();
    assert_eq!(
        fs::read(darner_data.join("7952987A").join("saves").join("slot4.bin")).unwrap(),
        b"s4"
    );
    assert_eq!(
        fs::read(shared.join("7952987A").join("saves").join("slot4.bin")).unwrap(),
        b"s4"
    );

    assert_eq!(
        fs::read_to_string(lsn_dir.join("data").join("7952987A").join("settings.ini")).unwrap(),
        "lsn=1\n"
    );
    assert_eq!(
        fs::read_to_string(darner_data.join("7952987A").join("settings.ini")).unwrap(),
        "darner_f1=1\n"
    );
    assert_eq!(
        fs::read_to_string(darner_data.join("7952987A").join("menu_style.ini")).unwrap(),
        "DARNER_MENU_LAYOUT=left\n"
    );

    model::delete_build_files(&lsn_dir, &home, &shared, "").unwrap();
    assert!(!lsn_dir.exists());
    for slot in ["slot1.bin", "slot2.bin", "slot3.bin", "slot4.bin"] {
        assert!(shared.join("7952987A").join("saves").join(slot).is_file());
    }
}

#[test]
fn updater_apply_handles_bare_exe_zip_preserve_and_retired_shaders() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let temp = temp("updater-bare-exe-zip");

    let mut zip_buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut zip_buf);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("LarpSandwich.exe", opts).unwrap();
        zip.write_all(b"MZ-new-launcher").unwrap();
        zip.start_file("bin/hustler.exe", opts).unwrap();
        zip.write_all(b"MZ-new-hustler").unwrap();
        zip.start_file("presets/My Settings.ini", opts).unwrap();
        zip.write_all(b"default=1\n").unwrap();
        zip.start_file("bin/bindings.ini", opts).unwrap();
        zip.write_all(b"default=1\n").unwrap();
        zip.start_file("bin/tools/shader-replace/new.compute.dxil", opts)
            .unwrap();
        zip.write_all(b"DXIL").unwrap();
        zip.finish().unwrap();
    }
    let zip_bytes = zip_buf.into_inner();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 2048];
            let n = stream.read(&mut req_buf).unwrap();
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let body: Vec<u8> = match path {
                "/bad/darner.exe" => b"not a pe file".to_vec(),
                "/good/darner.exe" => b"MZ-new-darner-binary".to_vec(),
                "/LarpSandwich-Native-v0.1.8-beta-win64.zip" => zip_bytes.clone(),
                _ => b"missing".to_vec(),
            };
            let status = if path == "/bad/darner.exe"
                || path == "/good/darner.exe"
                || path == "/LarpSandwich-Native-v0.1.8-beta-win64.zip"
            {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });

    let darner_dir = temp.path.join("Darner");
    fs::create_dir_all(&darner_dir).unwrap();
    fs::write(darner_dir.join("darner.exe"), b"MZ-old-darner").unwrap();
    fs::write(darner_dir.join("options.ini"), b"keep-opt=1\n").unwrap();
    fs::write(darner_dir.join("controls.ini"), b"keep-ctl=1\n").unwrap();
    let darner_preserve = vec!["options.ini".to_string(), "controls.ini".to_string()];

    let bad_err = updater::apply(
        &darner_dir,
        &format!("http://{addr}/bad/darner.exe"),
        &darner_preserve,
        &[],
    )
    .unwrap_err();
    assert!(bad_err.contains("not a valid Windows executable"), "{bad_err}");
    assert_eq!(fs::read(darner_dir.join("darner.exe")).unwrap(), b"MZ-old-darner");

    updater::apply(
        &darner_dir,
        &format!("http://{addr}/good/darner.exe"),
        &darner_preserve,
        &[],
    )
    .unwrap();
    assert_eq!(
        fs::read(darner_dir.join("darner.exe")).unwrap(),
        b"MZ-new-darner-binary"
    );
    assert_eq!(
        fs::read_to_string(darner_dir.join("options.ini")).unwrap(),
        "keep-opt=1\n"
    );
    assert_eq!(
        fs::read_to_string(darner_dir.join("controls.ini")).unwrap(),
        "keep-ctl=1\n"
    );

    let lsn_dir = temp.path.join("LarpSandwichNative");
    fs::create_dir_all(lsn_dir.join("presets")).unwrap();
    fs::create_dir_all(lsn_dir.join("bin").join("tools").join("shader-replace")).unwrap();
    fs::create_dir_all(lsn_dir.join("cache")).unwrap();
    fs::write(lsn_dir.join("LarpSandwich.exe"), b"MZ-old-launcher").unwrap();
    fs::write(lsn_dir.join("bin").join("hustler.exe"), b"MZ-old-hustler").unwrap();
    fs::write(lsn_dir.join("bin").join("larp.exe"), b"MZ-generated").unwrap();
    fs::write(lsn_dir.join("bin").join("render.pack"), b"PACK").unwrap();
    fs::write(lsn_dir.join("cache").join("pipelines.bin"), b"CACHE").unwrap();
    fs::write(lsn_dir.join("presets").join("My Settings.ini"), b"custom=1\n").unwrap();
    fs::write(lsn_dir.join("bin").join("bindings.ini"), b"custom-keys=1\n").unwrap();
    fs::write(
        lsn_dir
            .join("bin")
            .join("tools")
            .join("shader-replace")
            .join("retired.compute.dxil"),
        b"OLD",
    )
    .unwrap();

    updater::apply(
        &lsn_dir,
        &format!("http://{addr}/LarpSandwich-Native-v0.1.8-beta-win64.zip"),
        &[
            "presets/My Settings.ini".to_string(),
            "bin/bindings.ini".to_string(),
        ],
        &[],
    )
    .unwrap();
    server.join().unwrap();

    assert_eq!(
        fs::read(lsn_dir.join("LarpSandwich.exe")).unwrap(),
        b"MZ-new-launcher"
    );
    assert_eq!(
        fs::read(lsn_dir.join("bin").join("hustler.exe")).unwrap(),
        b"MZ-new-hustler"
    );
    assert_eq!(
        fs::read(lsn_dir.join("bin").join("larp.exe")).unwrap(),
        b"MZ-generated"
    );
    assert_eq!(
        fs::read(lsn_dir.join("bin").join("render.pack")).unwrap(),
        b"PACK"
    );
    assert_eq!(
        fs::read(lsn_dir.join("cache").join("pipelines.bin")).unwrap(),
        b"CACHE"
    );
    assert_eq!(
        fs::read_to_string(lsn_dir.join("presets").join("My Settings.ini")).unwrap(),
        "custom=1\n"
    );
    assert_eq!(
        fs::read_to_string(lsn_dir.join("bin").join("bindings.ini")).unwrap(),
        "custom-keys=1\n"
    );
    assert!(!lsn_dir
        .join("bin")
        .join("tools")
        .join("shader-replace")
        .join("retired.compute.dxil")
        .exists());
    assert!(lsn_dir
        .join("bin")
        .join("tools")
        .join("shader-replace")
        .join("new.compute.dxil")
        .is_file());
}

#[test]
fn ui_rail_renders_compact_window_with_many_builds() {
    let temp = temp("ui-compact-rail");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    state.log_open = true;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(780.0, 620.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
}

#[test]
#[ignore = "live download and extraction test for Darner and LarpSandwich Native on git.gtahub.st"]
fn live_verify_darner_and_larp_sandwich_native() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let darner = registry
        .builds
        .iter()
        .find(|b| b.id == "darner")
        .unwrap();
    let lsn = registry
        .builds
        .iter()
        .find(|b| b.id == "larp-sandwich-native")
        .unwrap();

    let temp = temp("live-darner-lsn");
    let darner_dest = temp.path.join("Darner");
    let lsn_dest = temp.path.join("LarpSandwichNative");

    let darner_tag = updater::download_build_spec_for_os(&darner.download, &darner_dest, true)
        .expect("darner download_build_spec_for_os failed");
    let darner_exe = darner_dest.join("darner.exe");
    assert!(darner_exe.is_file(), "darner.exe missing");
    let darner_size = fs::metadata(&darner_exe).unwrap().len();
    assert!(
        darner_size > 10 * 1024 * 1024,
        "darner.exe unexpectedly small: {darner_size}"
    );
    updater::verify_pe_executable(&darner_exe, "darner.exe").unwrap();
    assert_eq!(crate::detect_template(&darner_dest), "darner");
    eprintln!("[darner] OK tag={darner_tag} size={darner_size} bytes");

    let lsn_tag = updater::download_build_spec_for_os(&lsn.download, &lsn_dest, true)
        .expect("larp-sandwich-native download_build_spec_for_os failed");
    assert!(lsn_dest.join("LarpSandwich.exe").is_file());
    assert!(lsn_dest.join("bin").join("hustler.exe").is_file());
    assert!(lsn_dest.join("presets").join("My Settings.ini").is_file());
    assert!(lsn_dest.join("bin").join("bindings.ini").is_file());
    let has_dxil = fs::read_dir(lsn_dest.join("bin").join("tools").join("shader-replace"))
        .expect("bin/tools/shader-replace missing")
        .flatten()
        .any(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("dxil"))
                .unwrap_or(false)
        });
    assert!(has_dxil, "no .dxil files found in bin/tools/shader-replace");
    assert_eq!(crate::detect_template(&lsn_dest), "larp-sandwich-native");
    eprintln!("[larp-sandwich-native] OK tag={lsn_tag} dxil=true");
}

#[test]
fn darner_linux_proton_command_env_and_isolated_saves() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let darner = registry
        .builds
        .iter()
        .find(|b| b.id == "darner")
        .unwrap();
    assert!(darner.uses_direct_proton(false));
    assert!(!darner.uses_direct_proton(true));

    assert_eq!(
        model::preferred_proton(&[
            "/steam/Proton 11.0".to_string(),
            "/steam/GE-Proton11-17-x86_64".to_string(),
            "/steam/Proton - Experimental".to_string(),
        ]),
        Some("/steam/Proton - Experimental".to_string())
    );
    assert_eq!(
        model::preferred_proton(&[
            "/steam/Proton 11.0".to_string(),
            "/steam/GE-Proton11-17-x86_64".to_string(),
        ]),
        Some("/steam/GE-Proton11-17-x86_64".to_string())
    );

    assert_eq!(
        model::to_wine_path(Path::new("/mnt/KingstonSSD/Games/GTAVI")),
        "Z:\\mnt\\KingstonSSD\\Games\\GTAVI"
    );
    assert_eq!(
        model::to_wine_path(Path::new("C:\\Games\\GTAVI")),
        "C:\\Games\\GTAVI"
    );

    let temp = temp("darner-linux-proton");
    let build_dir = temp.path.join("Darner");
    let fsr_dir = build_dir.join("fsr");
    let cache_dir = build_dir.join("cache-next");
    fs::create_dir_all(&fsr_dir).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();
    fs::write(build_dir.join("darner.exe"), b"MZ").unwrap();
    fs::write(fsr_dir.join("amd_fidelityfx_loader_dx12.dll"), b"dll").unwrap();
    fs::write(cache_dir.join("entry.bin"), b"cache").unwrap();

    let mut values = model::BuildValues::default();
    values.path = build_dir.to_string_lossy().into_owned();
    values.prefix = temp.path.join("pfx").to_string_lossy().into_owned();
    values.proton = temp.path.join("Proton - Experimental").to_string_lossy().into_owned();
    let shared_saves = temp.path.join("data").join("saves");
    let game_dir = temp.path.join("GTAVI");
    let log_path = temp.path.join("logs").join("darner.log");

    assert_eq!(
        model::build_program_for_os(darner, &values, false),
        build_dir.join("darner.exe")
    );

    let env = model::build_environment_for_os(
        darner,
        &values,
        &game_dir.to_string_lossy(),
        &values.prefix,
        &values.proton,
        &shared_saves,
        &log_path,
        false,
    );
    let expected_data = temp.path.join("data").join("build-data").join("darner");
    assert_eq!(
        env.get("DARNER_DATA_DIR").map(String::as_str),
        Some(model::to_wine_path(&expected_data).as_str())
    );
    assert_eq!(
        env.get("DARNER_GAME_DIR").map(String::as_str),
        Some(model::to_wine_path(&game_dir).as_str())
    );
    assert_eq!(
        env.get("DARNER_FSR_PATH").map(String::as_str),
        Some(model::to_wine_path(&fsr_dir).as_str())
    );
    assert_eq!(
        env.get("DARNER_CACHE_DIR").map(String::as_str),
        Some(model::to_wine_path(&cache_dir).as_str())
    );
    assert_eq!(
        env.get("__GL_SHADER_DISK_CACHE_SIZE").map(String::as_str),
        Some("4294967295")
    );
    assert_eq!(
        env.get("WINEPREFIX").map(String::as_str),
        Some(values.prefix.as_str())
    );
    assert_eq!(
        env.get("STEAM_COMPAT_DATA_PATH").map(String::as_str),
        Some(values.prefix.as_str())
    );
    assert_eq!(
        env.get("PROTONPATH").map(String::as_str),
        Some(values.proton.as_str())
    );

    let cmd = model::build_command_for_os(
        darner,
        &values,
        &game_dir.to_string_lossy(),
        "",
        &shared_saves.to_string_lossy(),
        false,
        false,
    );
    assert!(cmd.iter().any(|arg| arg == &build_dir.join("darner.exe").to_string_lossy().into_owned()));
    assert!(cmd.iter().any(|arg| arg == "run"));
    assert!(cmd.iter().any(|arg| arg == "--execute"));
    assert!(cmd.iter().any(|arg| arg == "--"));
    assert!(cmd.iter().any(|arg| arg == "-skipToIIS"));

    let dry_cmd = model::build_command_for_os(
        darner,
        &values,
        &game_dir.to_string_lossy(),
        "",
        &shared_saves.to_string_lossy(),
        true,
        false,
    );
    assert!(!dry_cmd.iter().any(|arg| arg == "--execute"));

    #[cfg(unix)]
    {
        let core = crate::Core::open(
            temp.path.join("config"),
            temp.path.join("data"),
            Vec::new(),
            false,
        );
        let shared_title = core.saves_dir().join("7952987A");
        fs::create_dir_all(shared_title.join("saves")).unwrap();
        fs::write(shared_title.join("saves").join("slot0.sav"), b"save").unwrap();
        fs::write(shared_title.join("settings.ini"), b"other-port=1\n").unwrap();
        core.prepare_build_saves(darner).unwrap();
        let darner_title = expected_data.join("7952987A");
        assert!(darner_title.join("saves").join("slot0.sav").is_file());
        assert!(!darner_title.join("settings.ini").exists());
    }
}

#[test]
fn ui_self_update_shows_restart_now_button() {
    let temp = temp("ui-self-update-restart");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    state.page = ui::Page::Settings;
    state.self_update_installed = Some("v1.1.4".to_string());
    state.self_update_target = Some(temp.path.join("lucid"));
    state.alert = Some(ui::Alert {
        title: "Lucid updated".to_string(),
        text: "Lucid v1.1.4 was installed atomically.".to_string(),
        action: Some(("Restart now".to_string(), ui::Action::RestartSelf)),
    });
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(940.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
    assert_eq!(state.self_update_installed.as_deref(), Some("v1.1.4"));
    assert!(state.alert.is_some());
}

#[test]
fn auto_update_defaults_on_and_recommendation_card_renders() {
    let parsed: model::Settings = serde_json::from_str("{}").unwrap();
    assert!(parsed.auto_update);
    let disabled: model::Settings = serde_json::from_str(r#"{"auto_update": false}"#).unwrap();
    assert!(!disabled.auto_update);

    let temp = temp("ui-recommendation-card");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    let mut state = ui::UiState::new(&ctx);
    state.page = ui::Page::Tracker;
    state.system_profile = Some(crate::sysinfo::SystemProfile {
        os: "linux".to_string(),
        gpu_vendor: crate::sysinfo::GpuVendor::Amd,
        gpu_name: "AMD Radeon RX 7900 XTX".to_string(),
        ram_gb: Some(32),
        cpu_name: Some("AMD Ryzen 7 7800X3D".to_string()),
    });
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(940.0, 860.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
    assert!(state.system_profile.is_some());
}

#[test]
fn suspect_and_tequila_settings_saves_and_env_contract() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let suspect = registry.builds.iter().find(|b| b.id == "suspect").unwrap();
    let tequila = registry.builds.iter().find(|b| b.id == "tequila").unwrap();
    assert!(suspect.uses_direct_proton(false));
    assert!(!suspect.uses_direct_proton(true));
    assert!(!tequila.uses_direct_proton(false));

    let temp = temp("suspect-tequila-contract");
    let suspect_dir = temp.path.join("Suspect");
    let suspect_cache = suspect_dir.join("cache-next");
    fs::create_dir_all(&suspect_cache).unwrap();
    fs::write(suspect_dir.join("suspect-native.exe"), b"MZ").unwrap();
    fs::write(suspect_cache.join("entry.bin"), b"ok").unwrap();

    let mut svals = model::BuildValues::default();
    svals.path = suspect_dir.to_string_lossy().into_owned();
    svals.prefix = temp.path.join("suspect-pfx").to_string_lossy().into_owned();
    let shared_saves = temp.path.join("data").join("saves");
    let game_dir = temp.path.join("GTAVI");
    let log_path = temp.path.join("logs").join("suspect.log");

    let senv = model::build_environment_for_os(
        suspect,
        &svals,
        &game_dir.to_string_lossy(),
        &svals.prefix,
        "",
        &shared_saves,
        &log_path,
        false,
    );
    let expected_data = temp.path.join("data").join("build-data").join("suspect");
    assert_eq!(
        senv.get("SUSPECT_NATIVE_DATA_DIR").map(String::as_str),
        Some(model::to_wine_path(&expected_data).as_str())
    );
    assert_eq!(
        senv.get("SUSPECT_NATIVE_CACHE_DIR").map(String::as_str),
        Some(model::to_wine_path(&suspect_cache).as_str())
    );
    assert_eq!(
        senv.get("__GL_SHADER_DISK_CACHE_SIZE").map(String::as_str),
        Some("4294967295")
    );
    let scmd = model::build_command_for_os(
        suspect,
        &svals,
        &game_dir.to_string_lossy(),
        "",
        &shared_saves.to_string_lossy(),
        false,
        false,
    );
    assert!(scmd.iter().any(|a| a == &suspect_dir.join("suspect-native.exe").to_string_lossy().into_owned()));
    assert!(scmd.iter().any(|a| a == "--execute"));

    let tdir = temp.path.join("Tequila");
    fs::create_dir_all(tdir.join("linux")).unwrap();
    fs::write(tdir.join("linux").join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::write(tdir.join("tequila.exe"), b"MZ").unwrap();
    fs::write(tdir.join("CHANGELOG.md"), "## v0.8.2 (2026-12-29) — Notes\n").unwrap();
    let mut tvals = model::BuildValues::default();
    tvals.path = tdir.to_string_lossy().into_owned();
    assert_eq!(model::build_version(tequila, &tvals), "0.8.2");
    let tenv = model::build_environment_for_os(
        tequila,
        &tvals,
        &game_dir.to_string_lossy(),
        "",
        "",
        &shared_saves,
        &temp.path.join("logs").join("tequila.log"),
        false,
    );
    assert_eq!(tenv.get("TEQUILA_RUNNER").map(String::as_str), Some("proton"));
    assert_eq!(
        tenv.get("LARP_LINUX_DATA").map(String::as_str),
        Some(shared_saves.to_string_lossy().as_ref())
    );
}

#[test]
#[ignore = "live download and install verification for Suspect and Tequila from GitHub releases"]
fn live_verify_suspect_and_tequila() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let suspect = registry.builds.iter().find(|b| b.id == "suspect").unwrap();
    let tequila = registry.builds.iter().find(|b| b.id == "tequila").unwrap();
    let temp = temp("live-suspect-tequila");

    let suspect_dest = temp.path.join("Suspect");
    let suspect_tag = updater::download_build_spec_with_exe_for_os(
        &suspect.download,
        &suspect.exe_hint,
        &suspect_dest,
        false,
    )
    .expect("suspect download failed");
    let suspect_exe = suspect_dest.join("suspect-native.exe");
    assert!(suspect_exe.is_file(), "suspect-native.exe missing after rename");
    updater::verify_pe_executable(&suspect_exe, "suspect-native.exe").unwrap();
    assert_eq!(crate::detect_template(&suspect_dest), "suspect");
    let suspect_size = fs::metadata(&suspect_exe).unwrap().len();
    eprintln!("[suspect] OK tag={suspect_tag} size={suspect_size} bytes");

    let tequila_dest = temp.path.join("Tequila");
    let tequila_tag = updater::download_build_spec_with_exe_for_os(
        &tequila.download,
        &tequila.exe_hint,
        &tequila_dest,
        false,
    )
    .expect("tequila download failed");
    assert!(tequila_dest.join("tequila.exe").is_file(), "tequila.exe missing");
    assert!(
        tequila_dest.join("tequila-launcher.exe").is_file(),
        "tequila-launcher.exe missing"
    );
    assert!(
        tequila_dest.join("linux").join("run.sh").is_file(),
        "linux/run.sh missing"
    );
    assert!(
        tequila_dest.join("linux").join("common.sh").is_file(),
        "linux/common.sh missing"
    );
    assert!(
        tequila_dest.join("linux").join("setup.sh").is_file(),
        "linux/setup.sh missing"
    );
    assert!(
        tequila_dest.join("CHANGELOG.md").is_file(),
        "CHANGELOG.md missing"
    );
    let tvals = model::BuildValues {
        path: tequila_dest.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let ver = model::build_version(tequila, &tvals);
    assert!(!ver.is_empty(), "tequila version failed to parse from CHANGELOG.md");
    assert_eq!(crate::detect_template(&tequila_dest), "tequila");
    eprintln!("[tequila] OK tag={tequila_tag} parsed_version={ver}");
}

#[test]
fn unshared_cleanup_skips_shared_paths_and_deletes_only_build_owned_extras() {
    let temp = temp("unshared-cleanup");
    let home = temp.path.join("home");
    let data_dir = temp.path.join("data");
    let saves_dir = data_dir.join("saves");
    let shared_pfx = temp.path.join("shared-pfx");
    let unique_pfx = temp.path.join("unique-pfx");
    let shared_cache = temp.path.join("shared-cache");
    let unique_cache = temp.path.join("unique-cache");
    let isolated_data = data_dir.join("build-data").join("solo");
    let log_file = data_dir.join("logs").join("solo.log");
    let build_dir = temp.path.join("builds").join("solo");
    for d in [
        &home,
        &saves_dir,
        &shared_pfx,
        &unique_pfx,
        &shared_cache,
        &unique_cache,
        &isolated_data,
        &build_dir,
    ] {
        fs::create_dir_all(d).unwrap();
    }
    fs::create_dir_all(log_file.parent().unwrap()).unwrap();
    fs::write(&log_file, b"log").unwrap();
    fs::write(saves_dir.join("slot0.sav"), b"keep-me").unwrap();

    let mut solo = model::Build::default();
    solo.id = "solo".to_string();
    solo.path = build_dir.to_string_lossy().into_owned();
    solo.prefix_default = unique_pfx.to_string_lossy().into_owned();
    solo.data_mode = "isolated".to_string();
    solo.linux_proton = true;
    solo.update.clear_cache = vec![
        unique_cache.to_string_lossy().into_owned(),
        shared_cache.to_string_lossy().into_owned(),
    ];

    let mut buddy = model::Build::default();
    buddy.id = "buddy".to_string();
    buddy.prefix_default = shared_pfx.to_string_lossy().into_owned();
    buddy.update.clear_cache = vec![shared_cache.to_string_lossy().into_owned()];

    let builds = vec![solo.clone(), buddy];
    let extras = model::unshared_cleanup_paths(
        &solo,
        &builds,
        &|_| model::BuildValues::default(),
        &saves_dir,
        &data_dir,
        &home,
        "",
        false,
    );
    assert!(extras.contains(&unique_pfx), "{extras:?}");
    assert!(extras.contains(&unique_cache), "{extras:?}");
    assert!(extras.contains(&isolated_data), "{extras:?}");
    assert!(extras.contains(&log_file), "{extras:?}");
    assert!(!extras.contains(&shared_cache), "{extras:?}");
    assert!(!extras.contains(&shared_pfx), "{extras:?}");
    assert!(!extras.contains(&saves_dir), "{extras:?}");

    #[cfg(unix)]
    {
        let shared_sub = saves_dir.join("7952987A").join("saves");
        fs::create_dir_all(&shared_sub).unwrap();
        fs::write(shared_sub.join("save.dat"), b"safe").unwrap();
        fs::create_dir_all(isolated_data.join("7952987A")).unwrap();
        std::os::unix::fs::symlink(&shared_sub, isolated_data.join("7952987A").join("saves"))
            .unwrap();
    }

    let removed = model::delete_build_extras(&extras, &home, &saves_dir, "").unwrap();
    assert_eq!(removed.len(), extras.len());
    assert!(!unique_pfx.exists());
    assert!(!unique_cache.exists());
    assert!(!isolated_data.exists());
    assert!(!log_file.exists());
    assert!(shared_cache.is_dir());
    assert!(shared_pfx.is_dir());
    assert!(saves_dir.join("slot0.sav").is_file());
    #[cfg(unix)]
    assert!(saves_dir.join("7952987A").join("saves").join("save.dat").is_file());

    // Known Linux config folders are deleted only when unshared with other builds.
    let larp_cfg = home.join(".config").join("larp");
    let pengvin_cfg = home.join(".config").join("PengVIn");
    fs::create_dir_all(&larp_cfg).unwrap();
    fs::create_dir_all(&pengvin_cfg).unwrap();
    fs::write(larp_cfg.join("linux.env"), b"LARP=1").unwrap();
    fs::write(pengvin_cfg.join("config.toml"), b"").unwrap();

    let mut larp = model::Build::default();
    larp.id = "larp".to_string();
    let mut larp_amd = model::Build::default();
    larp_amd.id = "larp-amd".to_string();
    let mut pengvin = model::Build::default();
    pengvin.id = "pengvin".to_string();

    let shared_cfg_extras = model::unshared_cleanup_paths(
        &larp,
        &[larp.clone(), larp_amd.clone(), pengvin.clone()],
        &|_| model::BuildValues::default(),
        &saves_dir,
        &data_dir,
        &home,
        "",
        false,
    );
    assert!(!shared_cfg_extras.contains(&larp_cfg), "{shared_cfg_extras:?}");

    let solo_cfg_extras = model::unshared_cleanup_paths(
        &larp,
        &[larp.clone(), pengvin.clone()],
        &|_| model::BuildValues::default(),
        &saves_dir,
        &data_dir,
        &home,
        "",
        false,
    );
    assert!(solo_cfg_extras.contains(&larp_cfg), "{solo_cfg_extras:?}");
    assert!(!solo_cfg_extras.contains(&pengvin_cfg), "{solo_cfg_extras:?}");

    let pengvin_extras = model::unshared_cleanup_paths(
        &pengvin,
        &[pengvin.clone()],
        &|_| model::BuildValues::default(),
        &saves_dir,
        &data_dir,
        &home,
        "",
        false,
    );
    assert!(pengvin_extras.contains(&pengvin_cfg), "{pengvin_extras:?}");
}

#[test]
fn vodka_continued_and_hidden_tequila_visibility_rules() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let tequila = registry.builds.iter().find(|b| b.id == "tequila").unwrap();
    let vc = registry
        .builds
        .iter()
        .find(|b| b.id == "vodka-continued")
        .unwrap();
    assert!(tequila.hide_when_uninstalled);
    assert!(!vc.hide_when_uninstalled);

    let temp = temp("tequila-hide-unless-installed");
    let uninstalled = model::BuildValues {
        path: temp.path.join("missing").to_string_lossy().into_owned(),
        ..Default::default()
    };
    assert!(!tequila.visible_on_current_os(&uninstalled));
    assert!(vc.visible_on_current_os(&uninstalled));

    let installed_dir = temp.path.join("Tequila");
    fs::create_dir_all(installed_dir.join("linux")).unwrap();
    fs::write(installed_dir.join("tequila.exe"), b"MZ").unwrap();
    fs::write(installed_dir.join("linux").join("run.sh"), b"#!/bin/sh\n").unwrap();
    let installed = model::BuildValues {
        path: installed_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    assert!(tequila.visible_on_current_os(&installed));

    // Version regex matches vodka-continued's CHANGELOG.md format.
    let vc_dir = temp.path.join("VodkaContinued");
    fs::create_dir_all(&vc_dir).unwrap();
    fs::write(
        vc_dir.join("CHANGELOG.md"),
        "# Changelog\n\n## 1.1.5 - Fixes for crashes and growing memory use\n",
    )
    .unwrap();
    let vc_vals = model::BuildValues {
        path: vc_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    assert_eq!(model::build_version(vc, &vc_vals), "1.1.5");

    // Shared ~/.config/vodka stays protected when vodka-rdna is also registered.
    let home = temp.path.join("home");
    let data_dir = temp.path.join("data");
    let saves_dir = data_dir.join("saves");
    let vodka_cfg = home.join(".config").join("vodka");
    fs::create_dir_all(&vodka_cfg).unwrap();
    fs::create_dir_all(&saves_dir).unwrap();
    fs::write(vodka_cfg.join("launcher-config.json"), b"{}").unwrap();
    let vodka_rdna = registry
        .builds
        .iter()
        .find(|b| b.id == "vodka-rdna")
        .unwrap();
    let shared_extras = model::unshared_cleanup_paths(
        vc,
        &[vc.clone(), vodka_rdna.clone()],
        &|_| model::BuildValues::default(),
        &saves_dir,
        &data_dir,
        &home,
        "",
        false,
    );
    assert!(!shared_extras.contains(&vodka_cfg), "{shared_extras:?}");
    let solo_extras = model::unshared_cleanup_paths(
        vc,
        &[vc.clone()],
        &|_| model::BuildValues::default(),
        &saves_dir,
        &data_dir,
        &home,
        "",
        false,
    );
    assert!(solo_extras.contains(&vodka_cfg), "{solo_extras:?}");
}

#[test]
#[ignore = "live download and install verification for Vodka Continued on git.gtahub.st"]
fn live_verify_vodka_continued() {
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let vc = registry
        .builds
        .iter()
        .find(|b| b.id == "vodka-continued")
        .unwrap();
    let temp = temp("live-vodka-continued");

    let linux_dest = temp.path.join("VodkaContinued-Linux");
    let linux_tag = updater::download_build_spec_with_exe_for_os(
        &vc.download,
        &vc.exe_hint,
        &linux_dest,
        false,
    )
    .expect("vodka-continued linux download failed");
    assert!(!linux_tag.contains("beta"), "unexpected prerelease tag: {linux_tag}");
    let linux_exe = linux_dest.join("vodka-continued.exe");
    assert!(linux_exe.is_file(), "vodka-continued.exe missing");
    updater::verify_pe_executable(&linux_exe, "vodka-continued.exe").unwrap();
    let linux_launcher = linux_dest.join("vodka-continued-launcher");
    assert!(linux_launcher.is_file(), "vodka-continued-launcher missing");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&linux_launcher).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "vodka-continued-launcher not executable");
    }
    for rel in [
        "linux/run.sh",
        "linux/common.sh",
        "linux/setup.sh",
        "CHANGELOG.md",
    ] {
        assert!(linux_dest.join(rel).is_file(), "{rel} missing");
    }
    assert!(linux_dest.join("shader-replace").is_dir(), "shader-replace missing");
    let lvals = model::BuildValues {
        path: linux_dest.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let linux_ver = model::build_version(vc, &lvals);
    assert!(!linux_ver.is_empty(), "linux version failed to parse");
    assert!(
        !updater::should_update(&linux_ver, &linux_tag),
        "false update flagged: ver={linux_ver} tag={linux_tag}"
    );
    assert_eq!(crate::detect_template(&linux_dest), "vodka-continued");
    assert_eq!(crate::detect_exe_hint(&linux_dest).as_deref(), Some("vodka-continued.exe"));
    #[cfg(unix)]
    {
        let status = std::process::Command::new("bash")
            .args([
                "-n",
                &linux_dest.join("linux/run.sh").to_string_lossy(),
                &linux_dest.join("linux/common.sh").to_string_lossy(),
                &linux_dest.join("linux/setup.sh").to_string_lossy(),
            ])
            .status()
            .expect("bash -n failed to spawn");
        assert!(status.success(), "bash syntax check failed");
    }
    eprintln!("[vodka-continued linux] OK tag={linux_tag} parsed_version={linux_ver}");

    let win_dest = temp.path.join("VodkaContinued-Win");
    let win_tag = updater::download_build_spec_with_exe_for_os(
        &vc.download,
        &vc.exe_hint,
        &win_dest,
        true,
    )
    .expect("vodka-continued win download failed");
    assert_eq!(win_tag, linux_tag);
    let win_exe = win_dest.join("vodka-continued.exe");
    assert!(win_exe.is_file(), "win vodka-continued.exe missing");
    updater::verify_pe_executable(&win_exe, "vodka-continued.exe").unwrap();
    for rel in [
        "vodka-continued-launcher.exe",
        "scripts/get-runtimes.ps1",
        "native/vodka-native.exe",
        "CHANGELOG.md",
    ] {
        assert!(win_dest.join(rel).is_file(), "win {rel} missing");
    }
    let wvals = model::BuildValues {
        path: win_dest.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let win_ver = model::build_version(vc, &wvals);
    assert_eq!(win_ver, linux_ver);
    assert!(!updater::should_update(&win_ver, &win_tag));
    assert_eq!(crate::detect_template(&win_dest), "vodka-continued");
    assert_eq!(crate::detect_exe_hint(&win_dest).as_deref(), Some("vodka-continued.exe"));
    eprintln!("[vodka-continued win] OK tag={win_tag} parsed_version={win_ver}");
}

#[test]
fn portwatch_recommendation_uses_buckets_and_samples_and_builds_fps_url() {
    use crate::{portwatch, sysinfo};
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let mut snapshot = portwatch::Snapshot::default();
    let mut suspect_stats = portwatch::BuildStats::default();
    suspect_stats.name = "Suspect".to_string();
    suspect_stats.lab = Some(portwatch::LabProgress {
        score: 96.2,
        reached: "playable".to_string(),
        playable: true,
        ..Default::default()
    });
    suspect_stats.buckets.insert(
        "AMD+Linux".to_string(),
        portwatch::BucketStats {
            lab: Some(portwatch::LabProgress {
                score: 97.4,
                reached: "playable".to_string(),
                playable: true,
                ..Default::default()
            }),
            testers: 18,
            crashes_per_hour: Some(0.05),
            ..Default::default()
        },
    );
    snapshot
        .community
        .builds
        .insert("suspect".to_string(), suspect_stats);

    let mut pengvin_stats = portwatch::BuildStats::default();
    pengvin_stats.name = "PengVIn".to_string();
    pengvin_stats.lab = Some(portwatch::LabProgress {
        score: 96.0,
        reached: "playable".to_string(),
        playable: true,
        ..Default::default()
    });
    pengvin_stats.buckets.insert(
        "AMD+Linux".to_string(),
        portwatch::BucketStats {
            lab: Some(portwatch::LabProgress {
                score: 95.1,
                reached: "playable".to_string(),
                playable: true,
                ..Default::default()
            }),
            testers: 40,
            crashes_per_hour: Some(0.11),
            ..Default::default()
        },
    );
    snapshot
        .community
        .builds
        .insert("pengvin".to_string(), pengvin_stats);

    snapshot.samples = Some(portwatch::LabSamples {
        at: 1798529390555,
        days: 14,
        gpus: vec!["RX 9070 XT".to_string(), "RTX 5080".to_string()],
        cpus: vec!["Ryzen 7 7700".to_string()],
        builds: vec![
            portwatch::SampleBuild {
                id: "suspect".to_string(),
                name: "Suspect".to_string(),
                modes: portwatch::SampleModes {
                    on: vec![
                        vec![Some(0.0), Some(0.0), Some(32.0), Some(2.0), Some(5.0), Some(42.0), Some(31.0), Some(1.0)],
                        vec![Some(0.0), Some(0.0), Some(32.0), Some(2.0), Some(5.0), Some(40.0), Some(29.0), Some(1.0)],
                    ],
                },
            },
            portwatch::SampleBuild {
                id: "pengvin".to_string(),
                name: "PengVIn".to_string(),
                modes: portwatch::SampleModes {
                    on: vec![vec![Some(0.0), Some(0.0), Some(32.0), Some(2.0), Some(5.0), Some(35.0), None, Some(1.0)]],
                },
            },
        ],
    });

    let profile = sysinfo::SystemProfile {
        os: "linux".to_string(),
        gpu_vendor: sysinfo::GpuVendor::Amd,
        gpu_name: "AMD Radeon RX 9070/9070 XT/9070 GRE".to_string(),
        ram_gb: Some(32),
        cpu_name: Some("AMD Ryzen 7 7700 8-Core Processor".to_string()),
    };
    let rec = sysinfo::recommend_build_with_portwatch(&profile, &registry.builds, Some(&snapshot))
        .unwrap();
    assert_eq!(rec.build_id, "suspect");
    assert_eq!(rec.runner_up.as_deref(), Some("PengVIn"));
    assert_eq!(rec.source_label, "PortWatch Lab");
    assert!(rec.reason.contains("AMD, Linux"), "{}", rec.reason);
    assert!(rec.reason.contains("FPS"), "{}", rec.reason);
    assert!(rec.reason.contains("2 similar reports"), "{}", rec.reason);
    let url = rec.fps_url.unwrap();
    assert!(url.starts_with("https://portwatch-vi.xyz/fps/#build=suspect&gpu=RX+9070+XT"), "{url}");
    assert!(url.contains("&ram=32&os=Linux"), "{url}");

    // Offline fallback still works when no PortWatch snapshot is loaded.
    let fallback =
        sysinfo::recommend_build_with_portwatch(&profile, &registry.builds, None).unwrap();
    assert_eq!(fallback.build_id, "pengvin");
    assert_eq!(fallback.source_label, "Recommended");
}

#[test]
#[ignore = "live check against portwatch-vi.xyz/api/lab/samples and community.json"]
fn live_verify_portwatch_recommendation() {
    use crate::{portwatch, sysinfo};
    let temp = temp("live-pw-rec");
    let loaded = portwatch::load(&temp.path.join("portwatch"), true).expect("portwatch load");
    assert!(loaded.snapshot.samples.is_some(), "samples missing");
    let registry = model::load_registry(DEFAULT_REGISTRY, Path::new("/does/not/exist"));
    let profile = sysinfo::detect();
    let rec = sysinfo::recommend_build_with_portwatch(
        &profile,
        &registry.builds,
        Some(&loaded.snapshot),
    )
    .expect("recommendation missing");
    assert_eq!(rec.source_label, "PortWatch Lab");
    eprintln!(
        "[pw-rec] pc={} -> {} ({}) | {} | url={:?}",
        profile.summary_line(),
        rec.build_name,
        rec.runner_up.as_deref().unwrap_or("-"),
        rec.reason,
        rec.fps_url
    );
}

#[test]
fn ui_palette_meets_wcag_aa_contrast() {
    fn channel(v: u8) -> f64 {
        let s = v as f64 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    fn luminance(c: eframe::egui::Color32) -> f64 {
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }
    fn contrast(a: eframe::egui::Color32, b: eframe::egui::Color32) -> f64 {
        let (hi, lo) = (luminance(a).max(luminance(b)), luminance(a).min(luminance(b)));
        (hi + 0.05) / (lo + 0.05)
    }

    // Normal text pairs must meet WCAG 2 AA >= 4.5:1 against their immediate surface.
    for (name, fg, bg) in [
        ("TEXT on BG", ui::TEXT, ui::BG),
        ("TEXT on SURFACE", ui::TEXT, ui::SURFACE),
        ("TEXT on RAISED", ui::TEXT, ui::RAISED),
        ("TEXT on SURFACE_HOVER", ui::TEXT, ui::SURFACE_HOVER),
        ("MUTED on BG", ui::MUTED, ui::BG),
        ("MUTED on SURFACE", ui::MUTED, ui::SURFACE),
        ("MUTED on RAISED", ui::MUTED, ui::RAISED),
        ("MUTED on SURFACE_HOVER", ui::MUTED, ui::SURFACE_HOVER),
        ("ACCENT_INK on ACCENT", ui::ACCENT_INK, ui::ACCENT),
        ("DANGER_INK on DANGER", ui::DANGER_INK, ui::DANGER),
        (
            "TERMINAL_TEXT on TERMINAL_BG",
            ui::TERMINAL_TEXT,
            ui::TERMINAL_BG,
        ),
    ] {
        let ratio = contrast(fg, bg);
        assert!(ratio >= 4.5, "{name} contrast {ratio:.2}:1 is below 4.5:1");
    }

    // Semantic and accent indicators on dark surfaces must stay well above 3:1 (and >= 4.5:1 here).
    for (name, fg, bg) in [
        ("ACCENT on SURFACE", ui::ACCENT, ui::SURFACE),
        ("ACCENT on RAISED", ui::ACCENT, ui::RAISED),
        ("ACCENT on SURFACE_HOVER", ui::ACCENT, ui::SURFACE_HOVER),
        ("DANGER on SURFACE", ui::DANGER, ui::SURFACE),
        ("DANGER on RAISED", ui::DANGER, ui::RAISED),
        ("SUCCESS on SURFACE", ui::SUCCESS, ui::SURFACE),
        ("AMBER on SURFACE", ui::AMBER, ui::SURFACE),
        ("BLUE on SURFACE", ui::BLUE, ui::SURFACE),
    ] {
        let ratio = contrast(fg, bg);
        assert!(ratio >= 4.5, "{name} contrast {ratio:.2}:1 is below 4.5:1");
    }

    // Check tinted badge text contrast against blended tint on SURFACE.
    let blend = |fg: eframe::egui::Color32, bg: eframe::egui::Color32, alpha: f64| {
        let mix = |a: u8, b: u8| ((a as f64 * alpha) + (b as f64 * (1.0 - alpha))).round() as u8;
        eframe::egui::Color32::from_rgb(mix(fg.r(), bg.r()), mix(fg.g(), bg.g()), mix(fg.b(), bg.b()))
    };
    for (name, color) in [
        ("accent badge", ui::ACCENT),
        ("success badge", ui::SUCCESS),
        ("amber badge", ui::AMBER),
        ("blue badge", ui::BLUE),
        ("danger badge", ui::DANGER),
        ("amd badge", ui::AMD_RED),
        ("nvidia badge", ui::NVIDIA_GREEN),
        ("intel badge", ui::INTEL_CYAN),
    ] {
        let pill_bg = blend(color, ui::SURFACE, 0.14);
        let ratio = contrast(color, pill_bg);
        assert!(ratio >= 4.5, "{name} contrast {ratio:.2}:1 is below 4.5:1");
    }

    assert!(contrast(ui::ACCENT, ui::BG) >= 3.0);
    assert!(contrast(ui::DANGER, ui::BG) >= 3.0);
}

#[test]
fn ui_two_column_views_never_overflow_or_crush_columns() {
    let temp = temp("ui-two-col-geometry");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    core.settings.current_build = "tequila".to_string();
    let snapshot = crate::portwatch::parse_snapshot(
        r#"{"updated": "2026-12-17T10:25:36Z", "testers": 1477, "mods": [
            {"id": "m1", "name": "Vice Patch", "repo": "HexAbyss/vice-patch", "category": "fixes",
             "gh": {"description": "First mod description text that wraps cleanly inside its column.", "stars": 12, "licence": "MIT"},
             "works": [{"build": "recompdev-tequila", "name": "tequila", "yes": 4, "n": 4}]},
            {"id": "m2", "name": "HD Radar", "repo": "HexAbyss/hd-radar", "category": "ui",
             "gh": {"description": "Second mod description text in the right column.", "stars": 9, "licence": "GPL-3.0"},
             "works": [{"build": "recompdev-tequila", "name": "tequila", "yes": 3, "n": 3}]}
        ]}"#,
        r#"{"updated": "2026-12-17T09:17:29Z", "exe": {"status": "released", "releasedAt": "2026-11-23T14:36:00Z"},
            "news": [], "nukedBuilds": [], "dmca": [], "efforts": []}"#,
        r#"{"updated": "2026-12-17T10:00:00Z", "builds": {
            "pengvin": {"name": "PengVIn", "status": "testing", "testers": 1477, "lab": {"score": 98.3, "reached": "playable", "playable": true}},
            "recompdev-tequila": {"name": "Tequila", "status": "testing", "testers": 310, "lab": {"score": 94.1, "reached": "playable", "playable": true}}
        }}"#,
        util::now_epoch(),
    )
    .unwrap();

    let ctx = egui::Context::default();
    crate::apply_style(&ctx);
    let mut state = ui::UiState::new(&ctx);
    state.portwatch = Some(snapshot);
    state.servers.installed = Some(false);
    state.servers.loaded(Ok(vec![test_server("[EN] Long Named Roleplay Server | Voice + Text | Whitelist")]));
    state.system_profile = Some(crate::sysinfo::SystemProfile {
        os: "linux".to_string(),
        gpu_vendor: crate::sysinfo::GpuVendor::Amd,
        gpu_name: "AMD Radeon RX 9070/9070 XT/9070 GRE".to_string(),
        ram_gb: Some(32),
        cpu_name: Some("AMD Ryzen 7 7800X3D".to_string()),
    });
    state.meta = Some(ui::BuildMeta {
        version: "v0.8.2".to_string(),
        path: "/tmp/tequila".to_string(),
        run_missing: false,
        supports_install: true,
        has_update: true,
        native: false,
    });

    for (w, h) in [(1120.0, 840.0), (940.0, 860.0), (780.0, 620.0)] {
        for (page, tab) in [
            (ui::Page::Tracker, ui::Tab::Play),
            (ui::Page::Build, ui::Tab::Play),
            (ui::Page::Build, ui::Tab::Options),
            (ui::Page::Build, ui::Tab::Mods),
            (ui::Page::Build, ui::Tab::Saves),
            (ui::Page::Servers, ui::Tab::Play),
            (ui::Page::Settings, ui::Tab::Play),
        ] {
            state.page = page;
            state.tab = tab;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| ui::draw(ctx, &mut core, &mut state));
            for clipped in &out.shapes {
                let visible = clipped
                    .shape
                    .visual_bounding_rect()
                    .intersect(clipped.clip_rect);
                if visible.is_positive() {
                    assert!(
                        visible.right() <= w + 2.0,
                        "overflow right on {page:?}/{tab:?} at {w}x{h}: visible={visible:?}"
                    );
                }
                if let egui::epaint::Shape::Text(text_shape) = &clipped.shape {
                    let rows = &text_shape.galley.rows;
                    let text = text_shape.galley.job.text.as_str();
                    assert!(
                        rows.len() <= 4,
                        "crushed vertical text ({} rows: {text:?}) on {page:?}/{tab:?} at {w}x{h}",
                        rows.len()
                    );
                    if text.len() <= 12 && !text.contains('\n') && text.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '%') {
                        assert_eq!(
                            rows.len(),
                            1,
                            "crushed numeric text ({} rows: {text:?}) on {page:?}/{tab:?} at {w}x{h}",
                            rows.len()
                        );
                    }
                }
            }
        }
    }
}

fn test_server(name: &str) -> crate::servers::Server {
    crate::servers::Server {
        id: format!("cta:{:032x}", 7),
        name: name.to_string(),
        description: "A description by the server's owner that is long enough to wrap inside its \
                      column without pushing the Join button out of the row."
            .to_string(),
        tags: ["roleplay", "serious-rp", "english", "cross-play", "eu-north", "whitelisted"]
            .map(str::to_string)
            .to_vec(),
        players: 64,
        max_players: 64,
        whitelisted: true,
    }
}

/// Every text on screen with the middle of its place.
fn painted_texts(out: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
    out.shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::epaint::Shape::Text(text) => Some((
                text.galley.job.text.clone(),
                text.visual_bounding_rect().center(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn servers_page_shows_each_state_and_joins_only_when_it_can() {
    use crate::servers::ListError;
    let temp = temp("ui-servers");
    let mut core = Core::open(
        temp.path.join("config"),
        temp.path.join("data"),
        Vec::new(),
        false,
    );
    let ctx = egui::Context::default();
    crate::apply_style(&ctx);
    let mut state = ui::UiState::new(&ctx);
    state.page = ui::Page::Servers;
    let mut frame = |state: &mut ui::UiState, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 840.0),
            )),
            events,
            ..Default::default()
        };
        painted_texts(&ctx.run(input, |ctx| ui::draw(ctx, &mut core, state)))
    };
    let shows = |texts: &[(String, egui::Pos2)], wanted: &str| {
        texts.iter().any(|(text, _)| text.contains(wanted))
    };

    state.servers.loading = true;
    let texts = frame(&mut state, vec![]);
    assert!(shows(&texts, "Loading servers"));
    assert!(!shows(&texts, "AmericasM is not installed"));

    state.servers.loading = false;
    state.servers.installed = Some(false);
    for err in [ListError::Offline, ListError::BadAnswer] {
        state.servers.loaded(Err(err));
        let texts = frame(&mut state, vec![]);
        assert!(shows(&texts, err.text()));
        assert!(shows(&texts, "AmericasM is not installed"));
    }

    state.servers.loaded(Ok(Vec::new()));
    assert!(shows(&frame(&mut state, vec![]), "No public servers are online"));

    let server = test_server("Leonida");
    state.servers.loaded(Ok(vec![server.clone()]));
    state.servers.query = "nowhere".to_string();
    assert!(shows(&frame(&mut state, vec![]), "No servers match the search."));
    state.servers.query = "leonida".to_string();
    let texts = frame(&mut state, vec![]);
    for wanted in ["Leonida", "64/64", "Full", "Whitelist", "roleplay"] {
        assert!(shows(&texts, wanted), "{wanted}");
    }

    let mut click_join = |state: &mut ui::UiState| {
        frame(state, vec![]);
        let texts = frame(state, vec![]);
        let pos = texts.iter().find(|(text, _)| text == "Join").unwrap().1;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(state, vec![egui::Event::PointerMoved(pos)]);
        frame(state, vec![button(true)]);
        frame(state, vec![button(false)]);
        std::mem::take(&mut state.actions)
    };
    assert!(click_join(&mut state).is_empty(), "AmericasM is missing");
    state.servers.installed = Some(true);
    state.running = true;
    assert!(click_join(&mut state).is_empty(), "the game is running");
    state.running = false;
    let actions = click_join(&mut state);
    assert!(
        matches!(actions.as_slice(), [ui::Action::JoinServer(id)] if *id == server.id),
        "{actions:?}"
    );
}
