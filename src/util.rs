//! Small helpers shared by the launcher: local time, sizes, wildcard matching,
//! shell quoting, desktop dialogs and temporary directories.

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

pub fn epoch_of(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn format_local(fmt: &str) -> String {
    format_epoch(now_epoch(), fmt)
}

pub fn format_epoch(secs: i64, fmt: &str) -> String {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let stamp = secs as libc::time_t;
        if libc::localtime_r(&stamp, &mut tm).is_null() {
            return String::new();
        }
        let Ok(cfmt) = CString::new(fmt) else {
            return String::new();
        };
        let mut buffer = [0 as libc::c_char; 128];
        let written = libc::strftime(buffer.as_mut_ptr(), buffer.len(), cfmt.as_ptr(), &tm);
        if written == 0 {
            return String::new();
        }
        let bytes: Vec<u8> = buffer[..written].iter().map(|value| *value as u8).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

pub fn human_size(num: u64) -> String {
    let mut value = num as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value.abs() < 1024.0 || unit == "GB" {
            return if unit == "B" {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} GB")
}

/// `*` matches any run of characters (including `/`), `?` matches one.
/// That is the same behaviour the Python launcher got from `fnmatch`.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_text = 0usize;

    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            star_text = t;
            p += 1;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            star_text += 1;
            t = star_text;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

pub fn shell_quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@,+".contains(c))
    {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

pub fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn open_path(path: &Path) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("xdg-open {}: {err}", path.display()))
}

fn run_picker(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_string())
    }
}

/// Native folder picker through kdialog (KDE) or zenity (everything else).
pub fn pick_folder(start: &Path) -> Option<String> {
    let start = start.to_string_lossy().to_string();
    let mut kdialog = Command::new("kdialog");
    kdialog.arg("--getexistingdirectory").arg(&start);
    if let Some(path) = run_picker(&mut kdialog) {
        return Some(path);
    }
    let mut zenity = Command::new("zenity");
    zenity
        .arg("--file-selection")
        .arg("--directory")
        .arg(format!("--filename={}/", start.trim_end_matches('/')));
    run_picker(&mut zenity)
}

/// Native `*.exe` picker with a folder fallback handled by the caller.
pub fn pick_exe(start: &Path) -> Option<String> {
    let start = start.to_string_lossy().to_string();
    let mut kdialog = Command::new("kdialog");
    kdialog
        .arg("--getopenfilename")
        .arg(&start)
        .arg("*.exe|Windows programs");
    if let Some(path) = run_picker(&mut kdialog) {
        return Some(path);
    }
    let mut zenity = Command::new("zenity");
    zenity
        .arg("--file-selection")
        .arg("--file-filter=*.exe | Windows programs")
        .arg("--file-filter=All files | *")
        .arg(format!("--filename={}/", start.trim_end_matches('/')));
    run_picker(&mut zenity)
}

pub fn notify_error(title: &str, text: &str) {
    if Command::new("kdialog")
        .arg("--title")
        .arg(title)
        .arg("--error")
        .arg(text)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
    {
        return;
    }
    if Command::new("zenity")
        .arg("--error")
        .arg("--title")
        .arg(title)
        .arg("--text")
        .arg(text)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
    {
        return;
    }
    eprintln!("{title}: {text}");
}

pub fn write_json_atomic(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("serialize {}: {err}", path.display()))?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, text + "\n").map_err(|err| format!("{}: {err}", temporary.display()))?;
    fs::rename(&temporary, path).map_err(|err| format!("{}: {err}", path.display()))
}

/// Temporary directory that removes itself on drop.
pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "vi-launcher-{}-{}-{}",
            tag,
            std::process::id(),
            now_nanos()
        ));
        let _ = fs::create_dir_all(&path);
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
