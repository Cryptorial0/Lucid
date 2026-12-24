//! Shared save data: snapshots, pruning, restore and the one-time import from
//! the old per-build data directories.

use crate::util;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const DEFAULT_TITLE_ID: &str = "7952987A";
pub const SHARED_TITLE_SUBDIRS: &[&str] = &["saves", "storage", "profiles"];

#[derive(Clone, Debug)]
pub struct BackupEntry {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: SystemTime,
}

#[derive(Clone, Debug)]
pub struct SavesInfo {
    pub saves_dir: PathBuf,
    pub size: u64,
    pub newest: Option<SystemTime>,
    pub backup_count: usize,
    pub newest_backup: Option<String>,
}

impl SavesInfo {
    pub fn render(&self) -> String {
        let mut text = format!(
            "{} in {}",
            util::human_size(self.size),
            self.saves_dir.display()
        );
        if let Some(newest) = self.newest {
            text.push_str(&format!(
                ", last write {}",
                util::format_epoch(util::epoch_of(newest), "%Y-%m-%d %H:%M")
            ));
        }
        text.push_str(&format!("  |  {} backups", self.backup_count));
        if let Some(name) = &self.newest_backup {
            text.push_str(&format!(", newest {name}"));
        }
        text
    }
}

fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "backup".to_string()
    } else {
        cleaned
    }
}

/// Archive the shared saves. Returns `None` when there is nothing to save.
pub fn snapshot(
    saves_dir: &Path,
    backups_dir: &Path,
    build_id: &str,
) -> Result<Option<PathBuf>, String> {
    if !saves_dir.is_dir() {
        return Ok(None);
    }
    let entries: Vec<PathBuf> = fs::read_dir(saves_dir)
        .map_err(|err| format!("read {}: {err}", saves_dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    if entries.is_empty() {
        return Ok(None);
    }

    fs::create_dir_all(backups_dir).map_err(|err| format!("{}: {err}", backups_dir.display()))?;
    let base = format!(
        "{}-{}",
        sanitize(build_id),
        util::format_local("%Y%m%d-%H%M%S")
    );
    let mut archive = backups_dir.join(format!("{base}.tar.gz"));
    let mut counter = 2;
    while archive.exists() {
        archive = backups_dir.join(format!("{base}-{counter}.tar.gz"));
        counter += 1;
    }

    let file = File::create(&archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    let encoder = GzEncoder::new(file, Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for path in &entries {
        let Some(name) = path.file_name() else {
            continue;
        };
        let result = if path.is_dir() {
            builder.append_dir_all(name, path)
        } else {
            builder.append_path_with_name(path, name)
        };
        result.map_err(|err| format!("archive {}: {err}", path.display()))?;
    }
    let encoder = builder
        .into_inner()
        .map_err(|err| format!("finish archive: {err}"))?;
    encoder
        .finish()
        .map_err(|err| format!("finish archive: {err}"))?;
    Ok(Some(archive))
}

/// All snapshots, newest first.
pub fn list(backups_dir: &Path) -> Vec<BackupEntry> {
    let mut entries = Vec::new();
    let Ok(read_dir) = fs::read_dir(backups_dir) else {
        return entries;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("gz") {
            continue;
        }
        if !path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.ends_with(".tar.gz"))
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        entries.push(BackupEntry {
            path,
            size: metadata.len(),
            mtime: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        });
    }
    entries.sort_by(|a, b| {
        b.mtime
            .cmp(&a.mtime)
            .then_with(|| b.path.file_name().cmp(&a.path.file_name()))
    });
    entries
}

/// Keep the newest `keep` archives and delete the rest.
pub fn prune(backups_dir: &Path, keep: usize) -> Vec<PathBuf> {
    if keep == 0 {
        return Vec::new();
    }
    let mut entries = list(backups_dir);
    if entries.len() <= keep {
        return Vec::new();
    }
    let mut removed = Vec::new();
    for entry in entries.drain(keep..) {
        if fs::remove_file(&entry.path).is_ok() {
            removed.push(entry.path);
        }
    }
    removed
}

/// Restore a snapshot, taking a pre-restore snapshot first when possible.
pub fn restore(
    archive: &Path,
    saves_dir: &Path,
    backups_dir: &Path,
    build_id: &str,
) -> Result<Option<PathBuf>, String> {
    let safety = snapshot(saves_dir, backups_dir, &format!("{build_id}-pre-restore"))?;
    fs::create_dir_all(saves_dir).map_err(|err| format!("{}: {err}", saves_dir.display()))?;
    let file = File::open(archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    tar.unpack(saves_dir)
        .map_err(|err| format!("restore {}: {err}", archive.display()))?;
    Ok(safety)
}

fn is_port_private_entry(name: &str) -> bool {
    name.eq_ignore_ascii_case("settings.ini")
        || name.eq_ignore_ascii_case("menu_style.ini")
        || name.eq_ignore_ascii_case("controls.ini")
        || name.eq_ignore_ascii_case("bindings.ini")
        || name.eq_ignore_ascii_case("temp")
}

fn copy_dir(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|err| format!("{}: {err}", destination.display()))?;
    let read_dir = fs::read_dir(source).map_err(|err| format!("{}: {err}", source.display()))?;
    for entry in read_dir.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_port_private_entry(&name_str) {
            continue;
        }
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
        if path.is_file()
            && (extension.eq_ignore_ascii_case("log") || extension.eq_ignore_ascii_case("tmp"))
        {
            continue;
        }
        let target = destination.join(name);
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            copy_dir(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|err| format!("{}: {err}", target.display()))?;
        }
    }
    Ok(())
}

pub fn is_link_or_junction(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return meta.file_type().is_symlink() || (meta.file_attributes() & 0x400) != 0;
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub fn remove_link_or_junction(path: &Path) -> std::io::Result<()> {
    if !is_link_or_junction(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a link or junction",
        ));
    }
    #[cfg(windows)]
    {
        fs::remove_dir(path).or_else(|_| fs::remove_file(path))
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}

pub fn unlink_junctions_under(root: &Path) {
    if is_link_or_junction(root) {
        let _ = remove_link_or_junction(root);
        return;
    }
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if is_link_or_junction(&path) {
            let _ = remove_link_or_junction(&path);
        } else if fs::symlink_metadata(&path)
            .map(|meta| meta.is_dir())
            .unwrap_or(false)
        {
            unlink_junctions_under(&path);
        }
    }
}

fn create_dir_link(target: &Path, link: &Path) -> Result<(), String> {
    let resolved = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let text = resolved.to_string_lossy().into_owned();
        let clean_target = if text.starts_with(r"\\?\UNC\") {
            text
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            text
        };
        let output = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(&clean_target)
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|err| format!("mklink /J failed to run: {err}"))?;
        if !output.status.success() || !is_link_or_junction(link) {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(format!("mklink /J failed: {stderr}"));
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&resolved, link)
            .map_err(|err| format!("symlink {}: {err}", link.display()))
    }
}

fn merge_newer_files(src: &Path, dst: &Path) {
    if !src.is_dir() || same_path(src, dst) {
        return;
    }
    if fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(read_dir) = fs::read_dir(src) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if is_link_or_junction(&path) {
            continue;
        }
        let target = dst.join(entry.file_name());
        let is_dir = fs::symlink_metadata(&path)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        if is_dir {
            merge_newer_files(&path, &target);
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("log") || ext.eq_ignore_ascii_case("tmp") {
            continue;
        }
        let copy_it = if !target.exists() {
            true
        } else {
            let src_m = fs::metadata(&path).and_then(|m| m.modified()).ok();
            let dst_m = fs::metadata(&target).and_then(|m| m.modified()).ok();
            match (src_m, dst_m) {
                (Some(s), Some(d)) => s > d,
                _ => false,
            }
        };
        if copy_it {
            let _ = fs::copy(&path, &target);
        }
    }
}

fn collect_title_ids(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("saves").exists() || path.join("storage").exists() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                out.insert(name.to_string());
            }
        }
    }
}

/// Prepare a build-specific data folder where ONLY `saves`, `storage`, and
/// `profiles` under each title id are linked to Lucid's shared saves directory,
/// keeping port-private files like `settings.ini`, `menu_style.ini`,
/// `controls.ini`, and `temp/` isolated per build.
pub fn prepare_isolated_data_dir(
    build_data_dir: &Path,
    shared_saves_dir: &Path,
    legacy_source: Option<&Path>,
) -> Result<(), String> {
    if same_path(build_data_dir, shared_saves_dir) {
        return Ok(());
    }
    fs::create_dir_all(build_data_dir)
        .map_err(|err| format!("{}: {err}", build_data_dir.display()))?;
    fs::create_dir_all(shared_saves_dir)
        .map_err(|err| format!("{}: {err}", shared_saves_dir.display()))?;

    if let Some(legacy) = legacy_source {
        let marker = build_data_dir.join(".lucid-legacy-imported");
        if !marker.exists() && legacy.is_dir() && !same_path(legacy, build_data_dir) {
            for sub in SHARED_TITLE_SUBDIRS {
                let legacy_sub = legacy.join(DEFAULT_TITLE_ID).join(sub);
                if legacy_sub.is_dir() {
                    merge_newer_files(&legacy_sub, &shared_saves_dir.join(DEFAULT_TITLE_ID).join(sub));
                }
            }
            for ini in ["settings.ini", "menu_style.ini", "controls.ini", "bindings.ini"] {
                let src_ini = legacy.join(DEFAULT_TITLE_ID).join(ini);
                let dst_ini = build_data_dir.join(DEFAULT_TITLE_ID).join(ini);
                if src_ini.is_file() && !dst_ini.exists() {
                    if let Some(parent) = dst_ini.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = fs::copy(&src_ini, &dst_ini);
                }
            }
            let _ = fs::write(&marker, b"1\n");
        }
    }

    let mut title_ids = BTreeSet::new();
    title_ids.insert(DEFAULT_TITLE_ID.to_string());
    collect_title_ids(shared_saves_dir, &mut title_ids);
    collect_title_ids(build_data_dir, &mut title_ids);

    for title_id in title_ids {
        fs::create_dir_all(build_data_dir.join(&title_id))
            .map_err(|err| format!("{}: {err}", build_data_dir.join(&title_id).display()))?;
        fs::create_dir_all(shared_saves_dir.join(&title_id))
            .map_err(|err| format!("{}: {err}", shared_saves_dir.join(&title_id).display()))?;
        for sub in SHARED_TITLE_SUBDIRS {
            let shared_sub = shared_saves_dir.join(&title_id).join(sub);
            let build_sub = build_data_dir.join(&title_id).join(sub);
            if *sub == "profiles"
                && !shared_sub.exists()
                && !is_link_or_junction(&build_sub)
                && !build_sub.exists()
            {
                continue;
            }
            fs::create_dir_all(&shared_sub)
                .map_err(|err| format!("{}: {err}", shared_sub.display()))?;
            if is_link_or_junction(&build_sub) {
                if same_path(&build_sub, &shared_sub) {
                    continue;
                }
                let _ = remove_link_or_junction(&build_sub);
            } else if build_sub.is_dir() {
                merge_newer_files(&build_sub, &shared_sub);
                let _ = fs::remove_dir_all(&build_sub);
            }
            if create_dir_link(&shared_sub, &build_sub).is_err() {
                let _ = fs::create_dir_all(&build_sub);
                merge_newer_files(&shared_sub, &build_sub);
            }
        }
    }
    Ok(())
}

/// When directory links/junctions could not be created (for example on exFAT),
/// merge newer save files back into the shared saves folder after a run exits.
pub fn sync_fallback_data_dir(build_data_dir: &Path, shared_saves_dir: &Path) {
    if !build_data_dir.is_dir() || same_path(build_data_dir, shared_saves_dir) {
        return;
    }
    let Ok(read_dir) = fs::read_dir(build_data_dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let title_dir = entry.path();
        if !title_dir.is_dir() || is_link_or_junction(&title_dir) {
            continue;
        }
        let Some(title_id) = title_dir.file_name() else {
            continue;
        };
        for sub in SHARED_TITLE_SUBDIRS {
            let build_sub = title_dir.join(sub);
            if build_sub.is_dir() && !is_link_or_junction(&build_sub) {
                merge_newer_files(&build_sub, &shared_saves_dir.join(title_id).join(sub));
            }
        }
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// Import saves from the old per-build data directories, leaving originals in
/// place. Logs and temporary files are skipped; existing files are not touched.
pub fn migrate(saves_dir: &Path, legacy_dirs: &[PathBuf]) -> Vec<String> {
    let mut imported = Vec::new();
    if fs::create_dir_all(saves_dir).is_err() {
        return imported;
    }
    for legacy in legacy_dirs {
        if !legacy.is_dir() || same_path(legacy, saves_dir) {
            continue;
        }
        let mut imported_any = false;
        let Ok(read_dir) = fs::read_dir(legacy) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if is_port_private_entry(&name.to_string_lossy()) {
                continue;
            }
            let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
            if path.is_file()
                && (extension.eq_ignore_ascii_case("log") || extension.eq_ignore_ascii_case("tmp"))
            {
                continue;
            }
            let destination = saves_dir.join(name);
            if destination.exists() {
                continue;
            }
            let copied = if path.is_dir() {
                copy_dir(&path, &destination).is_ok()
            } else {
                fs::copy(&path, &destination).is_ok()
            };
            if copied {
                imported_any = true;
            }
        }
        if imported_any {
            imported.push(legacy.display().to_string());
        }
    }
    imported
}

/// Total size and newest write under the saves root, plus the backup count.
pub fn info(saves_dir: &Path, backups_dir: &Path) -> SavesInfo {
    let mut size = 0u64;
    let mut newest: Option<SystemTime> = None;
    if saves_dir.is_dir() {
        let mut stack = vec![saves_dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in read_dir.flatten() {
                let path = entry.path();
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.is_dir() {
                    stack.push(path);
                } else {
                    size += metadata.len();
                    if let Ok(modified) = metadata.modified() {
                        if newest.map(|current| modified > current).unwrap_or(true) {
                            newest = Some(modified);
                        }
                    }
                }
            }
        }
    }
    let backups = list(backups_dir);
    SavesInfo {
        saves_dir: saves_dir.to_path_buf(),
        size,
        newest,
        backup_count: backups.len(),
        newest_backup: backups
            .first()
            .and_then(|entry| entry.path.file_name())
            .map(|name| name.to_string_lossy().into_owned()),
    }
}
