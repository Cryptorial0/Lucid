//! Small helpers shared by the launcher: local time, sizes, wildcard matching,
//! shell quoting, desktop dialogs and temporary directories.

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(windows)]
pub fn format_epoch(secs: i64, fmt: &str) -> String {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    extern "system" {
        fn FileTimeToLocalFileTime(src: *const FileTime, dst: *mut FileTime) -> i32;
        fn FileTimeToSystemTime(src: *const FileTime, dst: *mut SystemTimeWin) -> i32;
    }
    // Windows FILETIME epoch is 1601-01-01 in 100ns ticks (11644473600s before Unix epoch).
    if let Some(ticks) = secs
        .checked_add(11_644_473_600)
        .and_then(|s| u64::try_from(s).ok())
        .and_then(|s| s.checked_mul(10_000_000))
    {
        let utc = FileTime {
            low: ticks as u32,
            high: (ticks >> 32) as u32,
        };
        let mut local = FileTime { low: 0, high: 0 };
        let mut st = SystemTimeWin::default();
        let ok = unsafe {
            FileTimeToLocalFileTime(&utc, &mut local) != 0
                && FileTimeToSystemTime(&local, &mut st) != 0
        };
        if ok {
            return fmt
                .replace("%Y", &format!("{:04}", st.year))
                .replace("%m", &format!("{:02}", st.month))
                .replace("%d", &format!("{:02}", st.day))
                .replace("%H", &format!("{:02}", st.hour))
                .replace("%M", &format!("{:02}", st.minute))
                .replace("%S", &format!("{:02}", st.second));
        }
    }
    // Fallback UTC civil calendar breakdown if the timestamp is out of FILETIME range.
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    fmt.replace("%Y", &format!("{year:04}"))
        .replace("%m", &format!("{m:02}"))
        .replace("%d", &format!("{d:02}"))
        .replace("%H", &format!("{hour:02}"))
        .replace("%M", &format!("{minute:02}"))
        .replace("%S", &format!("{second:02}"))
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

#[cfg(unix)]
pub fn open_path(path: &Path) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("xdg-open {}: {err}", path.display()))
}

#[cfg(windows)]
pub fn open_path(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    if path.is_dir() {
        Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("open {}: {err}", path.display()))
    } else {
        Command::new("rundll32.exe")
            .arg("url.dll,FileProtocolHandler")
            .arg(path)
            .creation_flags(0x0800_0000)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("open {}: {err}", path.display()))
    }
}

#[cfg(unix)]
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
#[cfg(unix)]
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

#[cfg(windows)]
pub fn pick_folder(start: &Path) -> Option<String> {
    rfd::FileDialog::new()
        .set_directory(start)
        .pick_folder()
        .map(|p| p.to_string_lossy().into_owned())
}

/// Native `*.exe` picker with a folder fallback handled by the caller.
#[cfg(unix)]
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

#[cfg(windows)]
pub fn pick_exe(start: &Path) -> Option<String> {
    rfd::FileDialog::new()
        .set_directory(start)
        .add_filter("Windows programs", &["exe"])
        .pick_file()
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(unix)]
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

#[cfg(windows)]
pub fn notify_error(title: &str, text: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(title)
        .set_description(text)
        .show();
}

/// Rename a file or directory, retrying briefly on Windows when Defender or
/// an indexer transiently holds a handle to a freshly written file.
pub fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let mut last_err = None;
        for attempt in 0..6 {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err)
                    if err.kind() == std::io::ErrorKind::PermissionDenied && attempt < 5 =>
                {
                    last_err = Some(err);
                    std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "rename failed")
        }))
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

pub fn write_json_atomic(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("serialize {}: {err}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data.json".to_string());
    let temporary = path.with_file_name(format!(
        ".{name}.tmp.{}.{}",
        std::process::id(),
        now_nanos()
    ));
    fs::write(&temporary, text + "\n").map_err(|err| format!("{}: {err}", temporary.display()))?;
    rename_with_retry(&temporary, path).map_err(|err| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {err}", path.display())
    })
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
