//! Shared save data: snapshots, pruning, restore and the one-time import from
//! the old per-build data directories.

use crate::util;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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

fn copy_dir(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|err| format!("{}: {err}", destination.display()))?;
    let read_dir = fs::read_dir(source).map_err(|err| format!("{}: {err}", source.display()))?;
    for entry in read_dir.flatten() {
        let path = entry.path();
        let target = destination.join(entry.file_name());
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            copy_dir(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|err| format!("{}: {err}", target.display()))?;
        }
    }
    Ok(())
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
            let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
            if path.is_file() && (extension == "log" || extension == "tmp") {
                continue;
            }
            let destination = saves_dir.join(entry.file_name());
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
