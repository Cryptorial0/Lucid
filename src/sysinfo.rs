//! Lightweight hardware detection and build recommendation.
//!
//! Uses read-only sysfs/procfs and `lspci` on Linux, and CIM via PowerShell on
//! Windows. Runs off the UI thread so startup stays responsive.

use crate::model::Build;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemProfile {
    pub os: String,
    pub gpu_vendor: GpuVendor,
    pub gpu_name: String,
    pub ram_gb: Option<u64>,
    pub cpu_name: Option<String>,
}

impl SystemProfile {
    pub fn summary_line(&self) -> String {
        let mut parts = Vec::new();
        if !self.gpu_name.trim().is_empty() {
            parts.push(self.gpu_name.trim().to_string());
        } else {
            parts.push(
                match self.gpu_vendor {
                    GpuVendor::Nvidia => "NVIDIA GPU",
                    GpuVendor::Amd => "AMD GPU",
                    GpuVendor::Intel => "Intel GPU",
                    GpuVendor::Unknown => "Unknown GPU",
                }
                .to_string(),
            );
        }
        if let Some(gb) = self.ram_gb {
            parts.push(format!("{gb} GB RAM"));
        }
        let os_label = match self.os.as_str() {
            "linux" => "Linux",
            "windows" => "Windows",
            other => other,
        };
        parts.push(os_label.to_string());
        parts.join(" - ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildRecommendation {
    pub build_id: String,
    pub build_name: String,
    pub reason: String,
    pub runner_up: Option<String>,
    pub source_label: String,
    pub fps_url: Option<String>,
}

pub fn detect() -> SystemProfile {
    #[cfg(windows)]
    {
        detect_windows()
    }
    #[cfg(not(windows))]
    {
        detect_linux()
    }
}

#[cfg(not(windows))]
fn detect_linux() -> SystemProfile {
    let mut gpu_candidates: Vec<(GpuVendor, String)> = Vec::new();
    if let Ok(output) = std::process::Command::new("lspci").output() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            gpu_candidates = parse_lspci_gpus(&text);
        }
    }
    if gpu_candidates.is_empty() {
        gpu_candidates = detect_sysfs_gpus(Path::new("/sys/class/drm"));
    }
    let (gpu_vendor, gpu_name) = pick_best_gpu(&gpu_candidates);

    let ram_gb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| parse_meminfo_gb(&text));
    let cpu_name = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| parse_cpuinfo_name(&text));

    SystemProfile {
        os: "linux".to_string(),
        gpu_vendor,
        gpu_name,
        ram_gb,
        cpu_name,
    }
}

#[cfg(windows)]
fn detect_windows() -> SystemProfile {
    use std::os::windows::process::CommandExt;
    let script = "\
        $gpus = @(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name); \
        $ram = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory; \
        $cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name); \
        $gpus | ForEach-Object { \"GPU:$_\" }; \
        if ($ram) { \"RAM:$ram\" }; \
        if ($cpu) { \"CPU:$cpu\" }";
    let mut gpu_candidates = Vec::new();
    let mut ram_gb = None;
    let mut cpu_name = None;
    if let Ok(output) = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let line = line.trim();
                if let Some(name) = line.strip_prefix("GPU:") {
                    let name = name.trim();
                    if !name.is_empty() {
                        gpu_candidates.push((classify_gpu_name(name), name.to_string()));
                    }
                } else if let Some(bytes_str) = line.strip_prefix("RAM:") {
                    if let Ok(bytes) = bytes_str.trim().parse::<u64>() {
                        ram_gb = Some((bytes + (1 << 29)) / (1 << 30));
                    }
                } else if let Some(name) = line.strip_prefix("CPU:") {
                    let name = name.trim();
                    if !name.is_empty() {
                        cpu_name = Some(name.to_string());
                    }
                }
            }
        }
    }
    let (gpu_vendor, gpu_name) = pick_best_gpu(&gpu_candidates);
    SystemProfile {
        os: "windows".to_string(),
        gpu_vendor,
        gpu_name,
        ram_gb,
        cpu_name,
    }
}

pub fn classify_gpu_name(name: &str) -> GpuVendor {
    let lower = name.to_lowercase();
    if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("quadro")
        || lower.contains("rtx ")
        || lower.contains("gtx ")
    {
        GpuVendor::Nvidia
    } else if lower.contains("amd")
        || lower.contains("ati ")
        || lower.contains("radeon")
        || lower.contains("advanced micro devices")
    {
        GpuVendor::Amd
    } else if lower.contains("intel")
        || lower.contains("iris")
        || lower.contains("arc ")
        || lower.contains("uhd graphics")
    {
        GpuVendor::Intel
    } else {
        GpuVendor::Unknown
    }
}

fn gpu_priority(vendor: GpuVendor, name: &str) -> u8 {
    let lower = name.to_lowercase();
    if lower.contains("llvmpipe")
        || lower.contains("vmware")
        || lower.contains("virtualbox")
        || lower.contains("qxl")
        || lower.contains("aspeed")
        || lower.contains("basic display")
        || lower.contains("microsoft basic")
    {
        return 0;
    }
    match vendor {
        GpuVendor::Nvidia => 4,
        GpuVendor::Amd => {
            if lower.contains("rx ") || lower.contains("rdna") {
                4
            } else {
                3
            }
        }
        GpuVendor::Intel => {
            if lower.contains("arc ") {
                3
            } else {
                2
            }
        }
        GpuVendor::Unknown => 1,
    }
}

pub fn pick_best_gpu(candidates: &[(GpuVendor, String)]) -> (GpuVendor, String) {
    candidates
        .iter()
        .max_by_key(|(vendor, name)| gpu_priority(*vendor, name))
        .cloned()
        .unwrap_or((GpuVendor::Unknown, String::new()))
}

pub fn parse_lspci_gpus(text: &str) -> Vec<(GpuVendor, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let lower = line.to_lowercase();
        let is_gpu = lower.contains("vga compatible controller")
            || lower.contains("3d controller")
            || lower.contains("display controller");
        if !is_gpu {
            continue;
        }
        let desc = line
            .split_once(": ")
            .map(|(_, rest)| rest)
            .unwrap_or(line)
            .trim();
        let desc = desc
            .split(" (rev ")
            .next()
            .unwrap_or(desc)
            .trim();
        if !desc.is_empty() {
            out.push((classify_gpu_name(desc), clean_gpu_label(desc)));
        }
    }
    out
}

fn clean_gpu_label(raw: &str) -> String {
    let mut s = raw
        .replace("Advanced Micro Devices, Inc. [AMD/ATI] ", "AMD ")
        .replace("NVIDIA Corporation ", "NVIDIA ")
        .replace("Intel Corporation ", "Intel ");
    if let Some(pos) = s.rfind('[') {
        if let Some(end) = s[pos + 1..].find(']') {
            let bracketed = s[pos + 1..pos + 1 + end].trim();
            if bracketed.len() >= 6 && !bracketed.eq_ignore_ascii_case("AMD/ATI") {
                let prefix = if s.starts_with("AMD ") && !bracketed.to_uppercase().contains("AMD") {
                    "AMD "
                } else if s.starts_with("NVIDIA ") && !bracketed.to_uppercase().contains("NVIDIA") {
                    "NVIDIA "
                } else if s.starts_with("Intel ") && !bracketed.to_uppercase().contains("INTEL") {
                    "Intel "
                } else {
                    ""
                };
                s = format!("{prefix}{bracketed}");
            }
        }
    }
    s.trim().to_string()
}

#[cfg(not(windows))]
fn detect_sysfs_gpus(drm_root: &Path) -> Vec<(GpuVendor, String)> {
    let mut out = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(drm_root) else {
        return out;
    };
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let vendor_path = entry.path().join("device").join("vendor");
        let Ok(vendor_hex) = std::fs::read_to_string(vendor_path) else {
            continue;
        };
        let (vendor, label) = match vendor_hex.trim().to_lowercase().as_str() {
            "0x10de" => (GpuVendor::Nvidia, "NVIDIA GPU"),
            "0x1002" => (GpuVendor::Amd, "AMD GPU"),
            "0x8086" => (GpuVendor::Intel, "Intel GPU"),
            _ => continue,
        };
        out.push((vendor, label.to_string()));
    }
    out
}

pub fn parse_meminfo_gb(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some((kb + 524_288) / 1_048_576);
        }
    }
    None
}

pub fn parse_cpuinfo_name(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("model name") {
            let val = rest.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn is_rtx_40_or_50(gpu_name: &str) -> bool {
    let lower = gpu_name.to_lowercase();
    lower.contains("rtx 40") || lower.contains("rtx 50")
}

#[cfg(test)]
pub fn recommend_build(
    profile: &SystemProfile,
    builds: &[Build],
) -> Option<BuildRecommendation> {
    recommend_build_with_portwatch(profile, builds, None)
}

/// Prefer live PortWatch Lab buckets and `/api/lab/samples` FPS estimates when
/// available, falling back to static hardware rules when offline.
pub fn recommend_build_with_portwatch(
    profile: &SystemProfile,
    builds: &[Build],
    snapshot: Option<&crate::portwatch::Snapshot>,
) -> Option<BuildRecommendation> {
    let supported: Vec<&Build> = builds
        .iter()
        .filter(|b| b.supported_on_os(&profile.os))
        .collect();
    if supported.is_empty() {
        return None;
    }

    if let Some(snap) = snapshot {
        let vendor_label = match profile.gpu_vendor {
            GpuVendor::Nvidia => Some("NVIDIA"),
            GpuVendor::Amd => Some("AMD"),
            GpuVendor::Intel => Some("Intel"),
            GpuVendor::Unknown => None,
        };
        let os_label = match profile.os.as_str() {
            "windows" => "Windows",
            "linux" => "Linux",
            other => other,
        };
        struct Candidate<'a> {
            build: &'a Build,
            pw_id: String,
            rank_score: f64,
            lab_score: f64,
            fps: Option<f64>,
            low_1pct: Option<f64>,
            sample_count: Option<usize>,
            bucket_label: Option<String>,
            testers: u64,
            crashes: Option<f64>,
            matched_gpu: Option<String>,
        }
        let mut ranked: Vec<Candidate<'_>> = Vec::new();
        for build in &supported {
            let pw_id = build.portwatch.trim();
            if pw_id.is_empty() {
                continue;
            }
            let Some(stats) = snap.build_stats(pw_id) else {
                continue;
            };
            let bucket_key_pair = vendor_label.map(|v| format!("{v}+{os_label}"));
            let (bucket_label, bucket) = bucket_key_pair
                .as_deref()
                .and_then(|k| stats.buckets.get(k).map(|b| (Some(format!("{}, {os_label}", vendor_label.unwrap())), b)))
                .or_else(|| stats.buckets.get(os_label).map(|b| (Some(os_label.to_string()), b)))
                .or_else(|| vendor_label.and_then(|v| stats.buckets.get(v).map(|b| (Some(v.to_string()), b))))
                .map(|(lbl, b)| (lbl, Some(b)))
                .unwrap_or((None, None));
            let est = snap.samples.as_ref().and_then(|samples| {
                crate::portwatch::estimate_fps_for_build(
                    samples,
                    pw_id,
                    &profile.gpu_name,
                    profile.cpu_name.as_deref(),
                    profile.ram_gb,
                    &profile.os,
                )
            });
            let lab_score = bucket
                .and_then(|b| b.lab.as_ref().map(|l| l.score))
                .unwrap_or_else(|| stats.lab_score());
            if lab_score <= 0.0 && est.is_none() {
                continue;
            }
            let testers = bucket.map(|b| b.testers).unwrap_or(stats.testers);
            let crashes = bucket
                .and_then(|b| b.crashes_per_hour)
                .or(stats.crashes_per_hour);
            let fps = est
                .as_ref()
                .map(|e| e.fps)
                .or_else(|| bucket.map(|b| b.gta.fps).filter(|f| *f > 0.0))
                .or_else(|| (stats.gta.fps > 0.0).then_some(stats.gta.fps));
            let low_1pct = est.as_ref().and_then(|e| e.low_1pct);
            let sample_count = est.as_ref().map(|e| e.samples);
            let matched_gpu = est.as_ref().and_then(|e| e.matched_gpu.clone());

            let mut rank_score = lab_score;
            if let Some(f) = fps {
                rank_score += (f * 0.1).min(6.0);
            }
            if let Some(c) = crashes {
                rank_score -= (c * 2.0).min(8.0);
            }
            if bucket_label
                .as_deref()
                .map(|l| l.contains(','))
                .unwrap_or(false)
            {
                rank_score += 1.5;
            }
            if let Some(sc) = sample_count {
                rank_score += (sc as f64 * 0.05).min(2.0);
            }
            ranked.push(Candidate {
                build,
                pw_id: pw_id.to_string(),
                rank_score,
                lab_score,
                fps,
                low_1pct,
                sample_count,
                bucket_label,
                testers,
                crashes,
                matched_gpu,
            });
        }
        ranked.sort_by(|a, b| b.rank_score.total_cmp(&a.rank_score));
        if let Some(best) = ranked.first() {
            let runner_up = ranked.get(1).map(|c| c.build.name.clone());
            let mut details = Vec::new();
            if let Some(fps) = best.fps {
                if let Some(low) = best.low_1pct {
                    details.push(format!("~{fps:.0} FPS (1% low {low:.0})"));
                } else {
                    details.push(format!("~{fps:.1} FPS"));
                }
            }
            if best.lab_score > 0.0 {
                details.push(format!("{:.1}% Lab", best.lab_score));
            }
            if let Some(sc) = best.sample_count {
                details.push(format!("{sc} similar reports"));
            } else if best.testers > 0 {
                details.push(format!("{} testers", best.testers));
            }
            if let Some(crashes) = best.crashes {
                details.push(format!("{crashes:.2} crashes/h"));
            }
            let scope = best
                .bucket_label
                .as_deref()
                .unwrap_or("PortWatch");
            let mut reason = if details.is_empty() {
                format!("Top-ranked build on PortWatch ({scope}).")
            } else {
                format!("{scope}: {}.", details.join(", "))
            };
            if let Some(gb) = profile.ram_gb {
                if gb < 16 {
                    reason.push_str(&format!(
                        " With {gb} GB RAM, start with Series S mode and Performance upscaling."
                    ));
                }
            }
            let gpu_for_url = best
                .matched_gpu
                .as_deref()
                .unwrap_or(&profile.gpu_name);
            let url = crate::portwatch::fps_url(
                &best.pw_id,
                gpu_for_url,
                profile.cpu_name.as_deref(),
                profile.ram_gb,
                &profile.os,
            );
            return Some(BuildRecommendation {
                build_id: best.build.id.clone(),
                build_name: best.build.name.clone(),
                reason,
                runner_up,
                source_label: "PortWatch Lab".to_string(),
                fps_url: Some(url),
            });
        }
    }

    let find = |id: &str| supported.iter().copied().find(|b| b.id == id);

    let (preferred_order, base_reason, runner_up_order): (&[&str], String, &[&str]) =
        match (profile.os.as_str(), profile.gpu_vendor) {
            ("linux", GpuVendor::Amd) => (
                &["pengvin", "vodka-continued", "vodka-rdna", "larp-amd", "tequila"],
                "Native Linux runtime with patched RADV and FSR4/FSR3 tuning for AMD GPUs."
                    .to_string(),
                &["vodka-continued", "vodka-rdna", "larp-amd"],
            ),
            ("linux", GpuVendor::Nvidia) => (
                &["vodka-continued", "tequila", "suspect", "darner", "pengvin"],
                "Strong all-around Linux NVIDIA support with DLSS, Streamline, Frame Gen, and Ray Reconstruction."
                    .to_string(),
                &["suspect", "darner", "pengvin"],
            ),
            ("linux", _) => (
                &["vodka-continued", "tequila", "suspect", "pengvin", "kovak"],
                "Broadest Linux upscaler support including XeSS, FSR, and DLSS.".to_string(),
                &["suspect", "pengvin", "kovak"],
            ),
            ("windows", GpuVendor::Amd) => (
                &["vodka-rdna", "vodka-continued", "larp-amd", "tequila"],
                "Tuned for AMD RDNA with FSR and XeSS runtimes plus the rain fix.".to_string(),
                &["vodka-continued", "larp-amd", "tequila"],
            ),
            ("windows", GpuVendor::Nvidia) => {
                let mut reason =
                    "Most broadly tested NVIDIA build with DLSS, Ray Reconstruction, Frame Gen, and XeSS."
                        .to_string();
                if is_rtx_40_or_50(&profile.gpu_name) && find("larp-sandwich-native").is_some() {
                    reason.push_str(
                        " On RTX 40/50 with ReBAR and game build 1.0.2.1, LarpSandwich Native is also worth trying.",
                    );
                }
                (&["vodka-continued", "tequila", "suspect", "darner", "larp-more-better"], reason, &["suspect", "darner", "larp-sandwich-native", "larp-more-better"])
            }
            ("windows", _) => (
                &["vodka-continued", "tequila", "larp-more-better", "kovak"],
                "Includes Intel XeSS, FSR, and DLSS runtime support.".to_string(),
                &["larp-more-better", "kovak"],
            ),
            _ => (
                &["vodka-continued", "tequila", "pengvin"],
                "Best general compatibility across supported hardware.".to_string(),
                &["suspect", "darner", "kovak"],
            ),
        };

    let primary = preferred_order
        .iter()
        .find_map(|id| find(id))
        .unwrap_or(supported[0]);
    let runner_up = runner_up_order
        .iter()
        .filter(|id| **id != primary.id)
        .find_map(|id| find(id))
        .map(|b| b.name.clone());

    let mut reason = base_reason;
    if let Some(gb) = profile.ram_gb {
        if gb < 16 {
            reason.push_str(&format!(
                " With {gb} GB RAM, start with Series S mode and Performance upscaling."
            ));
        }
    }

    Some(BuildRecommendation {
        build_id: primary.id.clone(),
        build_name: primary.name.clone(),
        reason,
        runner_up,
        source_label: "Recommended".to_string(),
        fps_url: if !primary.portwatch.trim().is_empty() {
            Some(crate::portwatch::fps_url(
                primary.portwatch.trim(),
                &profile.gpu_name,
                profile.cpu_name.as_deref(),
                profile.ram_gb,
                &profile.os,
            ))
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;

    #[test]
    fn parses_lspci_meminfo_and_cpuinfo() {
        let lspci = "\
00:02.0 VGA compatible controller: Intel Corporation AlderLake-S GT1 (rev 0c)
03:00.0 VGA compatible controller: Advanced Micro Devices, Inc. [AMD/ATI] Navi 31 [Radeon RX 7900 XTX] (rev c8)
";
        let gpus = parse_lspci_gpus(lspci);
        assert_eq!(gpus.len(), 2);
        let (vendor, name) = pick_best_gpu(&gpus);
        assert_eq!(vendor, GpuVendor::Amd);
        assert_eq!(name, "AMD Radeon RX 7900 XTX");

        assert_eq!(parse_meminfo_gb("MemTotal:       32768000 kB\n"), Some(31));
        assert_eq!(
            parse_cpuinfo_name("processor\t: 0\nmodel name\t: AMD Ryzen 7 7800X3D\n"),
            Some("AMD Ryzen 7 7800X3D".to_string())
        );

        let navi48 = "\
03:00.0 VGA compatible controller: Advanced Micro Devices, Inc. [AMD/ATI] Navi 48 [Radeon RX 9070/9070 XT/9070 GRE] (rev c0)
0f:00.0 VGA compatible controller: Advanced Micro Devices, Inc. [AMD/ATI] Raphael [Radeon 610M] (rev c5)
";
        let (vendor, name) = pick_best_gpu(&parse_lspci_gpus(navi48));
        assert_eq!(vendor, GpuVendor::Amd);
        assert_eq!(name, "AMD Radeon RX 9070/9070 XT/9070 GRE");
    }

    #[test]
    fn recommends_builds_for_os_and_gpu() {
        let registry =
            model::load_registry(crate::DEFAULT_REGISTRY, Path::new("/does/not/exist"));
        let linux_amd = SystemProfile {
            os: "linux".to_string(),
            gpu_vendor: GpuVendor::Amd,
            gpu_name: "AMD Radeon RX 7800 XT".to_string(),
            ram_gb: Some(32),
            cpu_name: None,
        };
        let rec = recommend_build(&linux_amd, &registry.builds).unwrap();
        assert_eq!(rec.build_id, "pengvin");
        assert_eq!(rec.runner_up.as_deref(), Some("Vodka Continued"));

        let linux_nv = SystemProfile {
            os: "linux".to_string(),
            gpu_vendor: GpuVendor::Nvidia,
            gpu_name: "NVIDIA GeForce RTX 4080".to_string(),
            ram_gb: Some(12),
            cpu_name: None,
        };
        let rec = recommend_build(&linux_nv, &registry.builds).unwrap();
        assert_eq!(rec.build_id, "vodka-continued");
        assert_eq!(rec.runner_up.as_deref(), Some("Suspect"));
        assert!(rec.reason.contains("12 GB RAM"));

        let win_amd = SystemProfile {
            os: "windows".to_string(),
            gpu_vendor: GpuVendor::Amd,
            gpu_name: "AMD Radeon RX 9070 XT".to_string(),
            ram_gb: Some(32),
            cpu_name: None,
        };
        let rec = recommend_build(&win_amd, &registry.builds).unwrap();
        assert_eq!(rec.build_id, "vodka-rdna");
        assert_eq!(rec.runner_up.as_deref(), Some("Vodka Continued"));

        let win_rtx50 = SystemProfile {
            os: "windows".to_string(),
            gpu_vendor: GpuVendor::Nvidia,
            gpu_name: "NVIDIA GeForce RTX 5070".to_string(),
            ram_gb: Some(32),
            cpu_name: None,
        };
        let rec = recommend_build(&win_rtx50, &registry.builds).unwrap();
        assert_eq!(rec.build_id, "vodka-continued");
        assert!(rec.reason.contains("LarpSandwich Native"));
    }
}
