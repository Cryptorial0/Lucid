//! GitHub release updater: newest asset matching a glob, unpack, merge over
//! the build, restore the files listed under `preserve`, clear caches.

use crate::util;
use serde::Deserialize;
use serde_json::Value;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn curl_command() -> Command {
    let mut cmd = Command::new("curl");
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

pub const SELF_REPO: &str = "Cryptorial0/Lucid";

#[cfg(unix)]
pub fn self_asset_glob() -> &'static str {
    if std::env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .is_some()
    {
        "lucid-linux-*.AppImage"
    } else {
        "lucid-linux-*|!*.AppImage"
    }
}

#[cfg(windows)]
pub fn self_asset_glob() -> &'static str {
    "lucid-windows-*.exe"
}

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

#[derive(Clone, Debug)]
pub struct SelfUpdateInfo {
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

fn trailing_semver(text: &str) -> Option<(u64, u64, u64)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = trimmed
        .rsplit(['-', '_'])
        .next()
        .unwrap_or(trimmed)
        .trim_start_matches(['v', 'V']);
    let mut parts = candidate.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn should_update(current: &str, tag: &str) -> bool {
    let tag = tag.trim();
    if tag.is_empty() {
        return false;
    }
    let current = current.trim();
    if current.is_empty() {
        return true;
    }
    if let (Some(a), Some(b)) = (trailing_semver(current), trailing_semver(tag)) {
        return b > a;
    }
    let c = current.trim_start_matches(['v', 'V']);
    let t = tag.trim_start_matches(['v', 'V']);
    !c.eq_ignore_ascii_case(t)
}

fn version_parts(text: &str) -> Option<(u64, u64, u64)> {
    let core = text
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Compare Lucid's own version with a release tag. Falls back to an
/// inequality check when either side is not a numeric version.
pub fn self_should_update(current: &str, tag: &str) -> bool {
    let tag = tag.trim();
    if tag.is_empty() {
        return false;
    }
    let current = current.trim();
    if current.is_empty() {
        return true;
    }
    match (version_parts(current), version_parts(tag)) {
        (Some(a), Some(b)) => b > a,
        _ => !current
            .trim_start_matches('v')
            .eq_ignore_ascii_case(tag.trim_start_matches('v')),
    }
}

pub fn self_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Ask GitHub for the newest Lucid release and return it when it is newer
/// than the running binary.
pub fn check_self() -> Result<Option<SelfUpdateInfo>, String> {
    let installed = self_version();
    let Some((tag, asset)) = check(SELF_REPO, self_asset_glob())? else {
        return Ok(None);
    };
    if !self_should_update(&installed, &tag) {
        return Ok(None);
    }
    Ok(Some(SelfUpdateInfo {
        tag,
        installed,
        asset_name: asset.name,
        asset_size: asset.size,
        asset_url: asset.browser_download_url,
    }))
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

/// Match an asset name against a `|`-separated glob specification where
/// `!pattern` clauses exclude matching assets (e.g. `LarpMoreBetter-*.zip|!*-dropin.zip`).
pub fn matches_asset_glob(asset_glob: &str, name: &str) -> bool {
    let mut positives = Vec::new();
    let mut negatives = Vec::new();
    for part in asset_glob.split('|') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(excluded) = trimmed.strip_prefix('!') {
            let excluded = excluded.trim();
            if !excluded.is_empty() {
                negatives.push(excluded);
            }
        } else {
            positives.push(trimmed);
        }
    }
    if positives.is_empty() {
        return false;
    }
    if negatives
        .iter()
        .any(|pattern| util::wildcard_match(pattern, name))
    {
        return false;
    }
    positives
        .iter()
        .any(|pattern| util::wildcard_match(pattern, name))
}

fn select_from_releases(releases: &[Release], asset_glob: &str) -> Option<(String, Asset)> {
    for stable_only in [true, false] {
        for release in releases {
            if stable_only && release.prerelease {
                continue;
            }
            for asset in &release.assets {
                if matches_asset_glob(asset_glob, &asset.name) {
                    return Some((release.tag_name.clone(), asset.clone()));
                }
            }
        }
    }
    None
}

/// Turn a release source into the JSON releases endpoint to query. Accepts an
/// `owner/repo` GitHub slug, a GitHub URL, or a Gitea/Forgejo URL such as
/// `https://git.gtahub.st/github/owner--repo`.
pub fn release_api_url(repo: &str) -> Result<String, String> {
    let trimmed = repo.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("No release source configured".to_string());
    }
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"));
    if let Some(rest) = without_scheme {
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        if host.eq_ignore_ascii_case("github.com") {
            if parts.len() < 2 {
                return Err(format!(
                    "Release source {repo} needs a GitHub owner and repository"
                ));
            }
            return Ok(format!(
                "https://api.github.com/repos/{}/{}/releases?per_page=20",
                parts[0], parts[1]
            ));
        }
        if parts.len() < 2 {
            return Err(format!(
                "Release source {repo} needs a host URL like https://host/owner/repo"
            ));
        }
        return Ok(format!(
            "https://{host}/api/v1/repos/{}/{}/releases?limit=20",
            parts[0], parts[1]
        ));
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() == 2 && !parts[0].contains('.') && !parts[0].contains(':') {
        return Ok(format!(
            "https://api.github.com/repos/{}/{}/releases?per_page=20",
            parts[0], parts[1]
        ));
    }
    if parts.len() >= 3 {
        let host = parts[0];
        return Ok(format!(
            "https://{host}/api/v1/repos/{}/{}/releases?limit=20",
            parts[1], parts[2]
        ));
    }
    Err(format!(
        "Release source {repo} is not an owner/repo slug or a release host URL"
    ))
}

fn fetch_releases(repo: &str) -> Result<Vec<Release>, String> {
    let url = release_api_url(repo)?;
    let temp = util::TempDir::new("api");
    let output = temp.path.join("releases.json");
    let result = curl_command()
        .args(["-sS", "-L", "--max-time", "60", "-A", "lucid", "-o"])
        .arg(&output)
        .args(["-w", "%{http_code}"])
        .arg(&url)
        .output()
        .map_err(|err| format!("curl is required for updates: {err}"))?;
    let code_text = String::from_utf8_lossy(&result.stdout).trim().to_string();
    let code = code_text
        .parse::<u16>()
        .ok()
        .filter(|code| (100..600).contains(code));
    if !result.status.success() && code.is_none() {
        let stderr = String::from_utf8_lossy(&result.stderr).trim().to_string();
        return Err(format!("Release request failed: {stderr}"));
    }
    let payload = fs::read_to_string(&output).unwrap_or_default();
    let parsed: Option<Value> = serde_json::from_str(&payload).ok();
    let api_message = parsed
        .as_ref()
        .and_then(|value| value.get("message"))
        .and_then(|value| value.as_str())
        .map(|message| message.to_string());
    match code {
        Some(200) => {}
        Some(404) => {
            return Err(format!(
                "Release source {repo} was not found (HTTP 404). The repository may have been removed or renamed."
            ));
        }
        Some(451) => {
            return Err(format!(
                "Release source {repo} is blocked on its host (HTTP 451). It may have been taken down; use a surviving mirror in builds.json."
            ));
        }
        Some(403) | Some(429) => {
            let detail = api_message
                .map(|message| format!(": {message}"))
                .unwrap_or_default();
            return Err(format!(
                "Release source {repo} refused the request (HTTP {}). GitHub rate limit or access restriction{detail}.",
                code.unwrap_or(0)
            ));
        }
        Some(other) if other >= 400 => {
            let detail = api_message
                .map(|message| format!(": {message}"))
                .unwrap_or_default();
            return Err(format!(
                "Release source {repo} returned HTTP {other}{detail}."
            ));
        }
        Some(other) => {
            return Err(format!(
                "Release source {repo} returned unexpected HTTP {other}."
            ));
        }
        None => {
            return Err(format!(
                "Release source {repo} did not return an HTTP response."
            ));
        }
    }
    let value: Value = serde_json::from_str(&payload)
        .map_err(|err| format!("Release source {repo} returned non-JSON: {err}"))?;
    if let Some(message) = value.get("message").and_then(|value| value.as_str()) {
        return Err(format!("Release API ({repo}): {message}"));
    }
    if !value.is_array() {
        return Err(format!(
            "Release source {repo} returned an unexpected response shape"
        ));
    }
    serde_json::from_value(value).map_err(|err| {
        format!("Release source {repo} returned an unexpected response shape: {err}")
    })
}

/// Ask GitHub for releases and pick the newest matching asset.
pub fn check(repo: &str, asset_glob: &str) -> Result<Option<(String, Asset)>, String> {
    let releases = fetch_releases(repo)?;
    Ok(select_from_releases(&releases, asset_glob))
}

fn has_exe(dir: &Path) -> bool {
    for candidate in [dir.to_path_buf(), dir.join("bin")] {
        let found = fs::read_dir(&candidate)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                let p = entry.path();
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("exe"))
                        .unwrap_or(false)
            });
        if found {
            return true;
        }
    }
    false
}

/// Find the folder inside an extracted archive that holds the OS entry point
/// (`linux/run.sh` on Unix, or an `.exe` at root or under `bin/` on Windows).
fn find_build_root_for_os(extract_dir: &Path, on_windows: bool) -> Result<PathBuf, String> {
    if on_windows {
        if has_exe(extract_dir) {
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
            if has_exe(&path) {
                return Ok(path);
            }
        }
        return Err(format!(
            "The archive has no .exe inside it (checked {}).",
            extract_dir.display()
        ));
    }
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

pub fn is_bare_exe_asset(name_or_url: &str) -> bool {
    let base = name_or_url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    base.to_ascii_lowercase().ends_with(".exe")
}

fn bare_exe_filename(name_or_url: &str) -> Result<String, String> {
    let base = name_or_url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    let name = base.rsplit('/').next().unwrap_or(base).trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || !name.to_ascii_lowercase().ends_with(".exe")
    {
        return Err(format!("Invalid executable asset name: {name_or_url}"));
    }
    Ok(name.to_string())
}

pub fn verify_pe_executable(path: &Path, label: &str) -> Result<(), String> {
    let len = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if len < 2 {
        return Err(format!("Downloaded {label} is not a valid Windows executable"));
    }
    let mut magic = [0u8; 2];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|err| format!("read {}: {err}", path.display()))?;
    if &magic != b"MZ" {
        return Err(format!("Downloaded {label} is not a valid Windows executable"));
    }
    Ok(())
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
            #[cfg(windows)]
            if let Ok(meta) = fs::metadata(&target) {
                let mut perms = meta.permissions();
                if perms.readonly() {
                    perms.set_readonly(false);
                    let _ = fs::set_permissions(&target, perms);
                }
            }
            fs::copy(&path, &target).map_err(|err| format!("{}: {err}", target.display()))?;
        } else if file_type.is_symlink() && path.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
            }
            #[cfg(windows)]
            if let Ok(meta) = fs::metadata(&target) {
                let mut perms = meta.permissions();
                if perms.readonly() {
                    perms.set_readonly(false);
                    let _ = fs::set_permissions(&target, perms);
                }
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
#[cfg(test)]
pub fn apply(
    target: &Path,
    asset_url: &str,
    preserve: &[String],
    clear_cache: &[PathBuf],
) -> Result<(), String> {
    apply_with_exe_name(target, asset_url, "", preserve, clear_cache)
}

/// Like [`apply`], optionally renaming a bare `.exe` asset to `exe_name`
/// (useful when releases embed the version in the executable filename).
pub fn apply_with_exe_name(
    target: &Path,
    asset_url: &str,
    exe_name: &str,
    preserve: &[String],
    clear_cache: &[PathBuf],
) -> Result<(), String> {
    let temp = util::TempDir::new("update");
    let extract_dir = temp.path.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|err| format!("{}: {err}", extract_dir.display()))?;

    let root = if is_bare_exe_asset(asset_url) {
        let fetched_name = bare_exe_filename(asset_url)?;
        let final_name = resolve_bare_exe_target_name(&fetched_name, exe_name);
        let downloaded = temp.path.join(&fetched_name);
        download_file(asset_url, &downloaded, "update the build", "900")?;
        verify_pe_executable(&downloaded, &fetched_name)?;
        let dest_exe = extract_dir.join(&final_name);
        fs::copy(&downloaded, &dest_exe).map_err(|err| format!("{}: {err}", dest_exe.display()))?;
        extract_dir.clone()
    } else {
        let url_base = asset_url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim();
        let candidate = url_base.rsplit('/').next().unwrap_or("");
        let lower = candidate.to_ascii_lowercase();
        let archive_name = if lower.ends_with(".zip")
            || lower.ends_with(".tar.gz")
            || lower.ends_with(".tgz")
        {
            candidate.to_string()
        } else {
            "download.zip".to_string()
        };
        let archive = temp.path.join(&archive_name);
        download_file(asset_url, &archive, "update the build", "900")?;
        extract_release_archive(&archive_name, &archive, &extract_dir)?;
        archive_root(&extract_dir)
    };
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

    for rel in [
        "bin/tools/shader-replace",
        "bin/shader-replace",
        "shader-replace",
    ] {
        if root.join(rel).is_dir() {
            clear_directory(&target.join(rel));
        }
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

fn download_file(url: &str, dest: &Path, label: &str, max_time: &str) -> Result<(), String> {
    let output = curl_command()
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--max-time",
            max_time,
            "-A",
            "lucid",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .output()
        .map_err(|err| format!("curl is required to {label}: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            return Err(format!("Download failed ({})", output.status));
        }
        return Err(format!("Download failed: {stderr}"));
    }
    Ok(())
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|err| format!("open {}: {err}", archive.display()))?;
    zip.extract(dest)
        .map_err(|err| format!("extract {}: {err}", archive.display()))
}

fn extract_tar_gz(archive_path: &Path, dest: &Path) -> Result<(), String> {
    let file =
        File::open(archive_path).map_err(|err| format!("{}: {err}", archive_path.display()))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    archive
        .unpack(dest)
        .map_err(|err| format!("extract {}: {err}", archive_path.display()))
}

fn find_content_root(extract_dir: &Path) -> Result<PathBuf, String> {
    let entries: Vec<PathBuf> = fs::read_dir(extract_dir)
        .map_err(|err| format!("read {}: {err}", extract_dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            !path
                .file_name()
                .map(|name| name == "__MACOSX")
                .unwrap_or(false)
        })
        .collect();
    if entries.len() == 1 && entries[0].is_dir() {
        Ok(entries[0].clone())
    } else {
        Ok(extract_dir.to_path_buf())
    }
}

fn fetch_linux_wrapper(contents_url: &str, dest_linux_dir: &Path) -> Result<(), String> {
    let temp = util::TempDir::new("wrapper-api");
    let output = temp.path.join("contents.json");
    download_file(contents_url, &output, "fetch linux wrapper listing", "30")?;
    let body = fs::read_to_string(&output).map_err(|err| format!("read wrapper listing: {err}"))?;
    let items: Vec<Value> =
        serde_json::from_str(&body).map_err(|err| format!("parse linux wrapper listing: {err}"))?;
    fs::create_dir_all(dest_linux_dir)
        .map_err(|err| format!("{}: {err}", dest_linux_dir.display()))?;
    for item in items {
        let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind != "file" {
            continue;
        }
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
        {
            continue;
        }
        let Some(url) = item
            .get("download_url")
            .and_then(|v| v.as_str())
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        let target = dest_linux_dir.join(name);
        download_file(url, &target, "download linux wrapper file", "60")?;
    }
    if !dest_linux_dir.join("run.sh").is_file() {
        return Err(format!(
            "Linux wrapper at {contents_url} did not contain run.sh"
        ));
    }
    Ok(())
}

fn extract_release_archive(
    asset_name: &str,
    archive: &Path,
    extract_dir: &Path,
) -> Result<(), String> {
    fs::create_dir_all(extract_dir).map_err(|err| format!("{}: {err}", extract_dir.display()))?;
    let lower = asset_name.to_lowercase();
    if lower.ends_with(".zip") {
        extract_zip(archive, extract_dir)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz(archive, extract_dir)
    } else {
        Err(format!("Unsupported build archive: {asset_name}"))
    }
}

fn resolve_bare_exe_target_name(asset_name: &str, exe_hint: &str) -> String {
    let hint = exe_hint.trim();
    if !hint.is_empty()
        && !hint.contains('/')
        && !hint.contains('\\')
        && hint != "."
        && hint != ".."
        && hint.to_ascii_lowercase().ends_with(".exe")
    {
        hint.to_string()
    } else {
        asset_name.to_string()
    }
}

/// Download and extract a fresh build from a `DownloadSpec`.
/// Supports optional `base_repo` + `base_asset_glob` extracted first before
/// overlaying the build archive, plus `linux_wrapper_url` fallback on Linux.
#[allow(dead_code)]
pub fn download_build_spec(
    spec: &crate::model::DownloadSpec,
    dest: &Path,
) -> Result<String, String> {
    download_build_spec_with_exe_for_os(spec, "", dest, cfg!(windows))
}

/// Like [`download_build_spec`], optionally renaming a bare `.exe` asset to
/// `exe_name` when `exe_name` is a plain `.exe` filename.
pub fn download_build_spec_with_exe(
    spec: &crate::model::DownloadSpec,
    exe_name: &str,
    dest: &Path,
) -> Result<String, String> {
    download_build_spec_with_exe_for_os(spec, exe_name, dest, cfg!(windows))
}

#[cfg(test)]
pub fn download_build_spec_for_os(
    spec: &crate::model::DownloadSpec,
    dest: &Path,
    on_windows: bool,
) -> Result<String, String> {
    download_build_spec_with_exe_for_os(spec, "", dest, on_windows)
}

pub fn download_build_spec_with_exe_for_os(
    spec: &crate::model::DownloadSpec,
    exe_name: &str,
    dest: &Path,
    on_windows: bool,
) -> Result<String, String> {
    let repo = spec.repo.trim();
    let asset_glob = spec.effective_asset_glob_for_os(on_windows);
    download_build_with_base_for_os(
        repo,
        asset_glob,
        spec.base_repo.trim(),
        spec.base_asset_glob.trim(),
        spec.linux_wrapper_url.trim(),
        exe_name,
        dest,
        on_windows,
    )
}

/// Download and extract a fresh build from the newest matching release asset.
/// Supports .zip, .tar.gz/.tgz, and bare Windows .exe releases. Extraction
/// happens beside the destination and is renamed into place only after it is
/// complete; an existing non-empty folder is never overwritten.
#[allow(dead_code)]
pub fn download_build(
    repo: &str,
    asset_glob: &str,
    linux_wrapper_url: &str,
    dest: &Path,
) -> Result<String, String> {
    download_build_with_base_for_os(
        repo,
        asset_glob,
        "",
        "",
        linux_wrapper_url,
        "",
        dest,
        cfg!(windows),
    )
}

#[allow(clippy::too_many_arguments)]
fn download_build_with_base_for_os(
    repo: &str,
    asset_glob: &str,
    base_repo: &str,
    base_asset_glob: &str,
    linux_wrapper_url: &str,
    exe_name: &str,
    dest: &Path,
    on_windows: bool,
) -> Result<String, String> {
    if dest.exists() {
        let empty = fs::read_dir(dest)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty {
            return Err(format!(
                "{} already exists and is not empty",
                dest.display()
            ));
        }
    }
    let has_base = !base_repo.is_empty() && !base_asset_glob.is_empty();
    let base_found = if has_base {
        Some(check(base_repo, base_asset_glob)?.ok_or_else(|| {
            format!("No base release asset matching {base_asset_glob} in {base_repo}")
        })?)
    } else {
        None
    };
    let (tag, asset) = check(repo, asset_glob)?
        .ok_or_else(|| format!("No release asset matching {asset_glob} in {repo}"))?;
    let temp = util::TempDir::new("download-build");

    let base_root = if let Some((_, base_asset)) = base_found {
        let base_archive = temp.path.join(format!("base-{}", base_asset.name));
        download_file(
            &base_asset.browser_download_url,
            &base_archive,
            "download base runtime",
            "900",
        )?;
        let base_extract = temp.path.join("extracted-base");
        extract_release_archive(&base_asset.name, &base_archive, &base_extract)?;
        Some(find_content_root(&base_extract)?)
    } else {
        None
    };

    let archive = temp.path.join(&asset.name);
    download_file(
        &asset.browser_download_url,
        &archive,
        "download the build",
        "900",
    )?;
    let extract_dir = temp.path.join("extracted");
    let (root, needs_wrapper) = if is_bare_exe_asset(&asset.name) {
        verify_pe_executable(&archive, &asset.name)?;
        fs::create_dir_all(&extract_dir)
            .map_err(|err| format!("{}: {err}", extract_dir.display()))?;
        let final_name = resolve_bare_exe_target_name(&asset.name, exe_name);
        let dest_exe = extract_dir.join(&final_name);
        fs::copy(&archive, &dest_exe).map_err(|err| format!("{}: {err}", dest_exe.display()))?;
        (extract_dir, false)
    } else {
        extract_release_archive(&asset.name, &archive, &extract_dir)?;
        let wrapper_url = if on_windows {
            ""
        } else {
            linux_wrapper_url.trim()
        };
        let base_has_linux_run = base_root
            .as_ref()
            .map(|r| r.join("linux").join("run.sh").is_file())
            .unwrap_or(false);
        match find_build_root_for_os(&extract_dir, on_windows) {
            Ok(root) => (root, false),
            Err(err) => {
                if base_has_linux_run {
                    (find_content_root(&extract_dir)?, false)
                } else if !wrapper_url.is_empty() {
                    (find_content_root(&extract_dir)?, true)
                } else {
                    return Err(err);
                }
            }
        }
    };

    let parent = dest
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "build".to_string());
    fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    let staging = parent.join(format!(
        ".{name}.download-{}-{}",
        std::process::id(),
        util::now_nanos()
    ));
    fs::create_dir_all(&staging).map_err(|err| format!("{}: {err}", staging.display()))?;
    if let Some(base_root) = &base_root {
        if let Err(err) = copy_tree_over(base_root, &staging) {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    }
    if let Err(err) = copy_tree_over(&root, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }
    if needs_wrapper {
        let wrapper_url = linux_wrapper_url.trim();
        if let Err(err) = fetch_linux_wrapper(wrapper_url, &staging.join("linux")) {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    }
    set_sh_exec_bits(&staging);
    if dest.exists() {
        if let Err(err) = fs::remove_dir(dest) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("{}: {err}", dest.display()));
        }
    }
    if let Err(err) = util::rename_with_retry(&staging, dest) {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("{}: {err}", dest.display()));
    }
    Ok(tag)
}

/// Replace a Lucid executable with the downloaded staging file.
pub fn install_self_binary(staging: &Path, target: &Path) -> Result<(), String> {
    if fs::metadata(staging).map(|meta| meta.len()).unwrap_or(0) == 0 {
        return Err("Downloaded Lucid binary is empty".to_string());
    }
    let mut magic = [0u8; 4];
    File::open(staging)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|err| format!("read {}: {err}", staging.display()))?;
    #[cfg(unix)]
    if &magic != b"\x7fELF" {
        return Err("Downloaded Lucid file is not a Linux executable".to_string());
    }
    #[cfg(windows)]
    if &magic[..2] != b"MZ" {
        return Err("Downloaded Lucid file is not a Windows executable".to_string());
    }
    let parent = target
        .parent()
        .ok_or_else(|| format!("{} has no parent folder", target.display()))?;
    fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    let next = parent.join(if cfg!(windows) {
        ".lucid.update.exe"
    } else {
        ".lucid.update"
    });
    fs::copy(staging, &next).map_err(|err| format!("{}: {err}", next.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&next, fs::Permissions::from_mode(0o755))
            .map_err(|err| format!("{}: {err}", next.display()))?;
    }
    #[cfg(windows)]
    let moved_old = if target.exists() {
        let old = target.with_extension("exe.old");
        let _ = fs::remove_file(&old);
        util::rename_with_retry(target, &old).map_err(|err| format!("move running exe: {err}"))?;
        Some(old)
    } else {
        None
    };
    util::rename_with_retry(&next, target).map_err(|err| {
        let _ = fs::remove_file(&next);
        #[cfg(windows)]
        if let Some(old) = &moved_old {
            let _ = util::rename_with_retry(old, target);
        }
        format!("replace {}: {err}", target.display())
    })?;
    Ok(())
}

/// Remove a leftover `*.exe.old` binary from a prior Windows self-update.
pub fn cleanup_old_self_binary() {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        if old.is_file() {
            let _ = fs::remove_file(&old);
        }
    }
}

/// Download and install the newer Lucid release, returning the replaced path.
/// The running process keeps its old image; the update applies on restart.
pub fn apply_self(info: &SelfUpdateInfo) -> Result<PathBuf, String> {
    let temp = util::TempDir::new("self-update");
    let staging = temp.path.join("lucid.new");
    download_file(&info.asset_url, &staging, "update Lucid", "600")?;
    let exe = std::env::current_exe().map_err(|err| format!("current_exe: {err}"))?;
    #[cfg(unix)]
    let target = if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        PathBuf::from(appimage)
    } else if exe.file_name().and_then(|name| name.to_str()) == Some("lucid") {
        exe
    } else {
        crate::model::home_dir().join(".local/bin/lucid")
    };
    #[cfg(windows)]
    let target = if exe
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("exe"))
        .unwrap_or(false)
    {
        exe
    } else {
        crate::model::data_home().join("Lucid").join("lucid.exe")
    };
    install_self_binary(&staging, &target)?;
    Ok(target)
}
