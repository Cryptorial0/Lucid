//! GitHub release updater: newest asset matching a glob, unpack, merge over
//! the build, restore the files listed under `preserve`, clear caches.

use crate::util;
use serde::Deserialize;
use serde_json::Value;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub build_id: String,
    pub build_name: String,
    pub tag: String,
    pub installed: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub asset_url: String,
}

#[derive(Debug, Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

pub fn should_update(current: &str, tag: &str) -> bool {
    if tag.trim().is_empty() {
        return false;
    }
    if current.trim().is_empty() {
        return true;
    }
    !current.trim().eq_ignore_ascii_case(tag.trim())
}

/// Parse a releases payload and select the newest asset. Stable releases are
/// preferred; prereleases are only used when no stable asset matches.
#[cfg(test)]
pub fn select_asset(payload: &str, asset_glob: &str) -> Result<Option<(String, Asset)>, String> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|err| format!("GitHub response is not JSON: {err}"))?;
    if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
        return Err(format!("GitHub API: {message}"));
    }
    let releases: Vec<Release> = serde_json::from_value(value)
        .map_err(|err| format!("GitHub response shape is unexpected: {err}"))?;
    Ok(select_from_releases(&releases, asset_glob))
}

fn select_from_releases(releases: &[Release], asset_glob: &str) -> Option<(String, Asset)> {
    for stable_only in [true, false] {
        for release in releases {
            if stable_only && release.prerelease {
                continue;
            }
            for asset in &release.assets {
                if util::wildcard_match(asset_glob, &asset.name) {
                    return Some((release.tag_name.clone(), asset.clone()));
                }
            }
        }
    }
    None
}

fn fetch_releases(repo: &str) -> Result<Vec<Release>, String> {
    let temp = util::TempDir::new("api");
    let output = temp.path.join("releases.json");
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
    let status = Command::new("curl")
        .args(["-fsSL", "--max-time", "30", "-A", "vi-launcher", "-o"])
        .arg(&output)
        .arg(&url)
        .status()
        .map_err(|err| format!("curl is required for updates: {err}"))?;
    if !status.success() {
        return Err(format!(
            "GitHub request failed ({}). No network or the API rate limit was hit.",
            status
        ));
    }
    let payload =
        fs::read_to_string(&output).map_err(|err| format!("read {}: {err}", output.display()))?;
    let value: Value = serde_json::from_str(&payload)
        .map_err(|err| format!("GitHub response is not JSON: {err}"))?;
    if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
        return Err(format!("GitHub API: {message}"));
    }
    serde_json::from_value(value)
        .map_err(|err| format!("GitHub response shape is unexpected: {err}"))
}

/// Ask GitHub for releases and pick the newest matching asset.
pub fn check(repo: &str, asset_glob: &str) -> Result<Option<(String, Asset)>, String> {
    let releases = fetch_releases(repo)?;
    Ok(select_from_releases(&releases, asset_glob))
}

/// Pick the newest portable ZIP from the newest release, for adding a build
/// from a GitHub link. Stable releases are preferred over prereleases.
pub fn select_zip_asset(repo: &str) -> Result<Option<(String, Asset)>, String> {
    let releases = fetch_releases(repo)?;
    for stable_only in [true, false] {
        for release in &releases {
            if stable_only && release.prerelease {
                continue;
            }
            if let Some(asset) = best_zip_asset(&release.assets) {
                return Ok(Some((release.tag_name.clone(), asset.clone())));
            }
        }
    }
    Ok(None)
}

fn best_zip_asset(assets: &[Asset]) -> Option<&Asset> {
    let mut best: Option<(&Asset, i32)> = None;
    for asset in assets {
        let name = asset.name.to_lowercase();
        if name.contains("source") || name.contains("sha256") || name.contains("checksum") {
            continue;
        }
        if !name.ends_with(".zip") {
            continue;
        }
        let mut score = 0;
        if name.contains("win64") {
            score += 3;
        } else if name.contains("linux") {
            score += 2;
        }
        if name.contains("portable") {
            score += 1;
        }
        if best.map(|(_, s)| score > s).unwrap_or(true) {
            best = Some((asset, score));
        }
    }
    best.map(|(asset, _)| asset)
}

/// Find the folder inside an extracted archive that holds `linux/run.sh`.
fn find_build_root(extract_dir: &Path) -> Result<PathBuf, String> {
    if extract_dir.join("linux").join("run.sh").is_file() {
        return Ok(extract_dir.to_path_buf());
    }
    let read_dir = fs::read_dir(extract_dir)
        .map_err(|err| format!("read {}: {err}", extract_dir.display()))?;
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path
            .file_name()
            .map(|name| name == "__MACOSX")
            .unwrap_or(false)
        {
            continue;
        }
        if path.join("linux").join("run.sh").is_file() {
            return Ok(path);
        }
    }
    Err(format!(
        "The archive has no linux/run.sh inside it (checked {}).",
        extract_dir.display()
    ))
}

/// Download a release ZIP and extract its build into `dest`, returning `dest`.
pub fn download_extract(asset_url: &str, dest: &Path) -> Result<PathBuf, String> {
    let temp = util::TempDir::new("addbuild");
    let archive = temp.path.join("download.zip");
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--max-time",
            "900",
            "-A",
            "vi-launcher",
            "-o",
        ])
        .arg(&archive)
        .arg(asset_url)
        .status()
        .map_err(|err| format!("curl is required to add a build: {err}"))?;
    if !status.success() {
        return Err(format!("Download failed ({status})"));
    }

    let extract_dir = temp.path.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|err| format!("{}: {err}", extract_dir.display()))?;
    let file = File::open(&archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|err| format!("open {}: {err}", archive.display()))?;
    zip.extract(&extract_dir)
        .map_err(|err| format!("extract {}: {err}", archive.display()))?;

    let root = find_build_root(&extract_dir)?;
    fs::create_dir_all(dest).map_err(|err| format!("{}: {err}", dest.display()))?;
    copy_tree_over(&root, dest)?;
    set_sh_exec_bits(dest);
    Ok(dest.to_path_buf())
}

/// Make `linux/*.sh` executable after an extract, matching the updater.
fn set_sh_exec_bits(root: &Path) {
    let linux_dir = root.join("linux");
    let Ok(read_dir) = fs::read_dir(&linux_dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("sh") {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(metadata) = fs::metadata(&path) {
                    let mut permissions = metadata.permissions();
                    permissions.set_mode(permissions.mode() | 0o111);
                    let _ = fs::set_permissions(&path, permissions);
                }
            }
        }
    }
}

/// Folder inside an extracted archive that actually holds the build.
pub fn archive_root(extract_dir: &Path) -> PathBuf {
    let nested = extract_dir.join("Larp");
    if nested.is_dir() {
        return nested;
    }
    let Ok(read_dir) = fs::read_dir(extract_dir) else {
        return extract_dir.to_path_buf();
    };
    let children: Vec<PathBuf> = read_dir
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name != "__MACOSX")
                .unwrap_or(true)
        })
        .collect();
    if children.len() == 1 && children[0].is_dir() {
        return children[0].clone();
    }
    extract_dir.to_path_buf()
}

fn walk_files(current: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read_dir) = fs::read_dir(current) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            walk_files(&path, out);
        } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
            out.push(path);
        }
    }
}

/// Files under `root` whose relative path matches one of the preserve globs.
pub fn collect_preserved(root: &Path, patterns: &[String]) -> Vec<(PathBuf, PathBuf)> {
    let mut files = Vec::new();
    walk_files(root, &mut files);
    let mut found = Vec::new();
    for path in files {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let text = relative.to_string_lossy().replace('\\', "/");
        if patterns
            .iter()
            .any(|pattern| util::wildcard_match(pattern, &text))
        {
            found.push((relative.to_path_buf(), path));
        }
    }
    found
}

fn copy_tree_over(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|err| format!("{}: {err}", destination.display()))?;
    let read_dir = fs::read_dir(source).map_err(|err| format!("{}: {err}", source.display()))?;
    for entry in read_dir.flatten() {
        let path = entry.path();
        let target = destination.join(entry.file_name());
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            copy_tree_over(&path, &target)?;
        } else if file_type.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
            }
            fs::copy(&path, &target).map_err(|err| format!("{}: {err}", target.display()))?;
        } else if file_type.is_symlink() && path.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
            }
            fs::copy(&path, &target).map_err(|err| format!("{}: {err}", target.display()))?;
        }
    }
    Ok(())
}

fn clear_directory(path: &Path) {
    if !path.is_dir() {
        return;
    }
    let Ok(read_dir) = fs::read_dir(path) else {
        return;
    };
    for entry in read_dir.flatten() {
        let target = entry.path();
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            let _ = fs::remove_dir_all(&target);
        } else {
            let _ = fs::remove_file(&target);
        }
    }
}

/// Download and install one release asset. Returns nothing on success.
pub fn apply(
    target: &Path,
    asset_url: &str,
    preserve: &[String],
    clear_cache: &[PathBuf],
) -> Result<(), String> {
    let temp = util::TempDir::new("update");
    let archive = temp.path.join("download.zip");
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--max-time",
            "900",
            "-A",
            "vi-launcher",
            "-o",
        ])
        .arg(&archive)
        .arg(asset_url)
        .status()
        .map_err(|err| format!("curl is required for updates: {err}"))?;
    if !status.success() {
        return Err(format!("Download failed ({status})"));
    }

    let extract_dir = temp.path.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|err| format!("{}: {err}", extract_dir.display()))?;
    let file = File::open(&archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|err| format!("open {}: {err}", archive.display()))?;
    zip.extract(&extract_dir)
        .map_err(|err| format!("extract {}: {err}", archive.display()))?;

    let root = archive_root(&extract_dir);
    if !root.is_dir() {
        return Err("The update archive did not contain a folder".to_string());
    }

    let preserved = collect_preserved(target, preserve);
    let preserve_dir = temp.path.join("preserve");
    for (relative, path) in &preserved {
        let destination = preserve_dir.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        fs::copy(path, &destination).map_err(|err| format!("{}: {err}", destination.display()))?;
    }

    copy_tree_over(&root, target)?;

    for (relative, _) in &preserved {
        let source = preserve_dir.join(relative);
        let destination = target.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        fs::copy(&source, &destination)
            .map_err(|err| format!("{}: {err}", destination.display()))?;
    }

    let linux_dir = target.join("linux");
    if let Ok(read_dir) = fs::read_dir(&linux_dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("sh") {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(metadata) = fs::metadata(&path) {
                        let mut permissions = metadata.permissions();
                        permissions.set_mode(permissions.mode() | 0o111);
                        let _ = fs::set_permissions(&path, permissions);
                    }
                }
            }
        }
    }

    for cache in clear_cache {
        clear_directory(cache);
    }
    Ok(())
}
