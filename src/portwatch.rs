//! PortWatch VI data from portwatch-vi.xyz: the mods catalogue, tracker
//! status and Lab build stats, plus mod download and install helpers.
//!
//! The site is static JSON on GitHub Pages, refreshed by its scout every few
//! hours. We cache one snapshot under `vi-launcher/portwatch/snapshot.json`
//! and only fetch again when the cache is older than `TTL_SECS` or the user
//! hits Refresh. If a fetch fails the cached snapshot is used.

use crate::util;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BASE_URL: &str = "https://portwatch-vi.xyz";
pub const SITE_URL: &str = "https://portwatch-vi.xyz/";
pub const MODS_URL: &str = "https://portwatch-vi.xyz/mods/";
pub const TTL_SECS: i64 = 30 * 60;

/// Treat an explicit JSON `null` the same as a missing field.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Deserialize a string-to-f64 map while tolerating `null` map values (or `null` for the map).
fn deserialize_f64_map_skip_nulls<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<BTreeMap<String, Option<f64>>>::deserialize(deserializer)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| v.map(|val| (k, val)))
        .collect())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub fetched_at: i64,
    pub mods: ModsFile,
    pub tracker: Tracker,
    pub community: Community,
    #[serde(default)]
    pub samples: Option<LabSamples>,
}

/// Public sample dataset from `GET /api/lab/samples` powering PortWatch `/fps/`.
/// Each row is `[gpu_idx, cpu_idx, ram_gb, os_id (1=Windows, 2=Linux), reached, fps, low_1pct, flags]`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LabSamples {
    pub at: i64,
    pub days: u64,
    pub gpus: Vec<String>,
    pub cpus: Vec<String>,
    pub builds: Vec<SampleBuild>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SampleBuild {
    pub id: String,
    pub name: String,
    pub modes: SampleModes,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SampleModes {
    #[serde(default)]
    pub on: Vec<Vec<Option<f64>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FpsEstimate {
    pub fps: f64,
    pub low_1pct: Option<f64>,
    pub samples: usize,
    pub matched_gpu: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModsFile {
    pub updated: String,
    pub testers: u64,
    #[serde(deserialize_with = "null_as_default")]
    pub mods: Vec<ModEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModEntry {
    pub id: String,
    pub name: String,
    pub repo: String,
    pub category: String,
    pub also: Vec<String>,
    pub likes: i64,
    pub trending: i64,
    pub today: i64,
    pub stale: bool,
    #[serde(deserialize_with = "null_as_default")]
    pub gh: GhMeta,
    #[serde(deserialize_with = "null_as_default")]
    pub works: Vec<Works>,
}

impl ModEntry {
    pub fn description(&self) -> &str {
        self.gh
            .description
            .as_deref()
            .or(self.gh.lead.as_deref())
            .unwrap_or("")
    }

    pub fn works_on(&self, build: &str) -> Option<&Works> {
        self.works.iter().find(|works| works.build == build)
    }

    pub fn stars(&self) -> u64 {
        self.gh.stars
    }

    pub fn release_tag(&self) -> Option<&str> {
        self.gh.release.as_ref().map(|release| release.tag.as_str())
    }

    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let haystack = format!(
            "{} {} {} {} {}",
            self.name,
            self.repo,
            self.category,
            self.description(),
            self.gh.lead.as_deref().unwrap_or("")
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|token| haystack.contains(token))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GhMeta {
    pub description: Option<String>,
    pub lead: Option<String>,
    pub stars: u64,
    pub forks: u64,
    pub pushed_at: Option<String>,
    pub licence: Option<String>,
    pub language: Option<String>,
    pub homepage: Option<String>,
    pub avatar: Option<String>,
    pub image: Option<String>,
    pub archived: bool,
    pub release: Option<Release>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    pub tag: String,
    pub at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Works {
    pub build: String,
    pub name: String,
    pub yes: u64,
    pub n: u64,
    pub dev: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tracker {
    pub updated: String,
    pub exe: ExeStatus,
    #[serde(deserialize_with = "null_as_default")]
    pub news: Vec<NewsItem>,
    #[serde(rename = "nukedBuilds", deserialize_with = "null_as_default")]
    pub nuked: Vec<NukedBuild>,
    #[serde(deserialize_with = "null_as_default")]
    pub dmca: Vec<DmcaNotice>,
    #[serde(deserialize_with = "null_as_default")]
    pub efforts: Vec<Effort>,
}

/// One tracked effort on the PortWatch VI ranked board.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Effort {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "null_as_default")]
    pub repo: Option<String>,
    pub branch: String,
    pub tier: String,
    #[serde(deserialize_with = "null_as_default")]
    pub gpu: Vec<String>,
    pub approach: String,
    pub target: String,
    pub summary: String,
    pub highlights: Vec<String>,
    pub blockers: Vec<String>,
    pub gta: GtaProgress,
    pub stats: EffortStats,
}

/// Per-effort progress milestones and numbers from the tracker board.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GtaProgress {
    pub loads: f64,
    pub boots: f64,
    pub menu: f64,
    pub world: f64,
    pub playable: f64,
    pub story: f64,
    pub render: f64,
    pub fps: f64,
    #[serde(rename = "vramGb")]
    pub vram_gb: Option<f64>,
    #[serde(rename = "ramGb")]
    pub ram_gb: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LabProgress {
    #[serde(deserialize_with = "null_as_default")]
    pub score: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub reached: String,
    #[serde(deserialize_with = "null_as_default")]
    pub playable: bool,
    #[serde(deserialize_with = "null_as_default")]
    pub tracks: LabTracks,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LabTracks {
    #[serde(deserialize_with = "null_as_default")]
    pub perf: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub render: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub memory: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EffortStats {
    pub stars: u64,
    pub forks: u64,
    #[serde(rename = "openIssues")]
    pub open_issues: u64,
    #[serde(rename = "createdAt")]
    pub created_at: Option<String>,
    #[serde(rename = "pushedAt")]
    pub pushed_at: Option<String>,
    pub archived: bool,
}

impl Effort {
    /// `owner/repo` when the repo field looks like a GitHub slug.
    pub fn repo_url(&self) -> Option<String> {
        repo_to_url(self.repo.as_deref())
    }
}

fn repo_to_url(raw: Option<&str>) -> Option<String> {
    let repo = raw.unwrap_or("").trim();
    if repo.is_empty() {
        return None;
    }
    if repo.starts_with("http://") || repo.starts_with("https://") {
        return Some(repo.to_string());
    }
    if repo.starts_with("rad:") {
        let rid = repo.split('@').next().unwrap_or(repo);
        return Some(format!(
            "https://radicle.network/nodes/iris.radicle.network/{rid}"
        ));
    }
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() == 2 && !parts[0].contains('.') && !parts[0].contains(':') {
        Some(format!("https://github.com/{repo}"))
    } else {
        None
    }
}

impl Snapshot {
    pub fn effort(&self, id: &str) -> Option<&Effort> {
        self.tracker.efforts.iter().find(|effort| effort.id == id)
    }

    pub fn build_stats(&self, id: &str) -> Option<&BuildStats> {
        self.community.builds.get(id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExeStatus {
    pub status: String,
    #[serde(rename = "expected")]
    pub expected: Option<String>,
    #[serde(rename = "releasedAt")]
    pub released_at: Option<String>,
    #[serde(rename = "by")]
    pub by: Option<String>,
    #[serde(rename = "note")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewsItem {
    pub id: String,
    pub date: String,
    pub category: String,
    pub title: String,
    pub dek: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NukedBuild {
    pub lab: Option<String>,
    pub effort: Option<String>,
    pub name: String,
    pub repo: Option<String>,
    pub at: String,
    pub cause: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DmcaNotice {
    pub date: String,
    pub url: String,
    #[serde(rename = "repoCount")]
    pub repo_count: u64,
    pub tracked: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Community {
    pub updated: String,
    pub builds: BTreeMap<String, BuildStats>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildStats {
    pub name: String,
    pub repo: Option<String>,
    #[serde(rename = "iconUrl")]
    pub icon_url: Option<String>,
    #[serde(rename = "effortId", deserialize_with = "null_as_default")]
    pub effort_id: String,
    pub status: String,
    pub testers: u64,
    #[serde(rename = "fpsMedian")]
    pub fps_median: Option<f64>,
    #[serde(rename = "refFps")]
    pub ref_fps: Option<f64>,
    #[serde(rename = "worksShare")]
    pub works_share: Option<f64>,
    #[serde(rename = "crashesPerHour")]
    pub crashes_per_hour: Option<f64>,
    #[serde(rename = "fpsRange")]
    pub fps_range: Option<Vec<f64>>,
    #[serde(default, deserialize_with = "deserialize_f64_map_skip_nulls")]
    pub features: BTreeMap<String, f64>,
    pub gta: GtaProgress,
    pub lab: Option<LabProgress>,
    #[serde(rename = "byVendor")]
    pub by_vendor: BTreeMap<String, VendorStats>,
    #[serde(rename = "byOs")]
    pub by_os: BTreeMap<String, VendorStats>,
    #[serde(default)]
    pub gpus: Vec<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub modes: BTreeMap<String, ModeStats>,
    #[serde(default)]
    pub buckets: BTreeMap<String, BucketStats>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModeStats {
    pub testers: u64,
    #[serde(rename = "crashesPerHour")]
    pub crashes_per_hour: Option<f64>,
    #[serde(rename = "byVendor")]
    pub by_vendor: BTreeMap<String, VendorStats>,
    #[serde(rename = "byOs")]
    pub by_os: BTreeMap<String, VendorStats>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BucketStats {
    pub lab: Option<LabProgress>,
    pub gta: GtaProgress,
    pub testers: u64,
    #[serde(rename = "worksShare")]
    pub works_share: Option<f64>,
    #[serde(rename = "crashesPerHour")]
    pub crashes_per_hour: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VendorStats {
    pub reports: u64,
    pub fps: Option<f64>,
}

impl BuildStats {
    pub fn repo_url(&self) -> Option<String> {
        repo_to_url(self.repo.as_deref())
    }

    /// Tester count shown on PortWatch (defaults to RT-on mode when present).
    pub fn display_testers(&self) -> u64 {
        self.modes
            .get("on")
            .map(|m| m.testers)
            .filter(|&n| n > 0)
            .unwrap_or(self.testers)
    }

    pub fn has_os(&self, os: &str) -> bool {
        if !self.platforms.is_empty() {
            return self.platforms.iter().any(|p| p.eq_ignore_ascii_case(os));
        }
        let by_os = self
            .modes
            .get("on")
            .filter(|m| !m.by_os.is_empty())
            .map(|m| &m.by_os)
            .unwrap_or(&self.by_os);
        by_os
            .iter()
            .any(|(key, stats)| key.eq_ignore_ascii_case(os) && stats.reports > 0)
    }

    pub fn has_vendor_declared(&self, vendor: &str) -> bool {
        self.gpus.iter().any(|g| g.eq_ignore_ascii_case(vendor))
    }

    pub fn has_vendor_reports(&self, vendor: &str) -> bool {
        let by_vendor = self
            .modes
            .get("on")
            .filter(|m| !m.by_vendor.is_empty())
            .map(|m| &m.by_vendor)
            .unwrap_or(&self.by_vendor);
        by_vendor
            .iter()
            .any(|(key, stats)| key.eq_ignore_ascii_case(vendor) && stats.reports > 0)
    }

    pub fn lab_score(&self) -> f64 {
        self.lab.as_ref().map(|lab| lab.score).unwrap_or(0.0)
    }

    pub fn vendor_fps(&self, vendor: &str) -> Option<f64> {
        let by_vendor = self
            .modes
            .get("on")
            .filter(|m| !m.by_vendor.is_empty())
            .map(|m| &m.by_vendor)
            .unwrap_or(&self.by_vendor);
        by_vendor
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(vendor))
            .and_then(|(_, stats)| stats.fps)
    }

    pub fn os_fps(&self, os: &str) -> Option<f64> {
        self.by_os
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(os))
            .and_then(|(_, stats)| stats.fps)
    }
}

/// A warning about the selected build in the tracker data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildAlert {
    pub text: String,
    pub url: Option<String>,
}

impl Snapshot {
    pub fn exe_line(&self) -> String {
        let exe = &self.tracker.exe;
        match exe.status.as_str() {
            "released" => {
                let date = exe
                    .released_at
                    .as_deref()
                    .map(short_date)
                    .or_else(|| exe.expected.as_deref().map(short_date));
                match date {
                    Some(date) => format!("Exe released {date}"),
                    None => "Exe released".to_string(),
                }
            }
            "" => "Exe status unknown".to_string(),
            other => match exe.expected.as_deref() {
                Some(date) => format!("Exe {other}, expected {}", short_date(date)),
                None => format!("Exe {other}"),
            },
        }
    }

    pub fn latest_news(&self) -> Option<&NewsItem> {
        self.tracker.news.first()
    }

    /// Tracker warnings that name the given PortWatch build id.
    pub fn build_alerts(&self, portwatch_id: &str) -> Vec<BuildAlert> {
        let id = portwatch_id.trim();
        if id.is_empty() {
            return Vec::new();
        }
        let mut alerts = Vec::new();
        for nuked in &self.tracker.nuked {
            let named = [nuked.lab.as_deref(), nuked.effort.as_deref()]
                .into_iter()
                .flatten()
                .any(|value| value == id);
            if named {
                let name = if nuked.name.trim().is_empty() {
                    id
                } else {
                    nuked.name.as_str()
                };
                alerts.push(BuildAlert {
                    text: format!("{} was taken down ({}, {})", name, nuked.cause, nuked.at),
                    url: nuked.url.clone(),
                });
            }
        }
        for notice in &self.tracker.dmca {
            if notice.tracked.iter().any(|tracked| tracked == id) {
                alerts.push(BuildAlert {
                    text: format!("DMCA notice {} names {}", notice.date, id),
                    url: if notice.url.trim().is_empty() {
                        None
                    } else {
                        Some(notice.url.clone())
                    },
                });
            }
        }
        alerts
    }
}

/// Turn a full ISO date or timestamp into `YYYY-MM-DD`.
pub fn short_date(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 10 {
        trimmed[..10].to_string()
    } else {
        trimmed.to_string()
    }
}

pub struct LoadResult {
    pub snapshot: Snapshot,
    pub from_cache: bool,
    pub warning: Option<String>,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("lucid")
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(5)
        .build()
        .into()
}

fn fetch_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut response = agent
        .get(url)
        .call()
        .map_err(|err| format!("{url}: {err}"))?;
    response
        .body_mut()
        .read_to_string()
        .map_err(|err| format!("{url}: {err}"))
}

pub fn parse_snapshot(
    mods_json: &str,
    tracker_json: &str,
    community_json: &str,
    fetched_at: i64,
) -> Result<Snapshot, String> {
    let mods: ModsFile =
        serde_json::from_str(mods_json).map_err(|err| format!("mods.json: {err}"))?;
    let tracker: Tracker =
        serde_json::from_str(tracker_json).map_err(|err| format!("tracker.json: {err}"))?;
    let community: Community =
        serde_json::from_str(community_json).map_err(|err| format!("community.json: {err}"))?;
    Ok(Snapshot {
        fetched_at,
        mods,
        tracker,
        community,
        samples: None,
    })
}

pub fn cache_path(portwatch_dir: &Path) -> PathBuf {
    portwatch_dir.join("snapshot.json")
}

pub fn installed_path(portwatch_dir: &Path) -> PathBuf {
    portwatch_dir.join("installed.json")
}

pub fn staging_dir(portwatch_dir: &Path, mod_id: &str) -> PathBuf {
    portwatch_dir.join("staging").join(sanitize_id(mod_id))
}

fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn read_cache(path: &Path) -> Option<Snapshot> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Snapshot>(&text).ok()
}

fn write_cache(path: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let value =
        serde_json::to_value(snapshot).map_err(|err| format!("serialize snapshot: {err}"))?;
    util::write_json_atomic(path, &value)
}

fn fetch_snapshot() -> Result<Snapshot, String> {
    let agent = agent();
    let mods_json = fetch_text(&agent, &format!("{BASE_URL}/data/mods.json"))?;
    let tracker_json = fetch_text(&agent, &format!("{BASE_URL}/data/tracker.json"))?;
    let community_json = fetch_text(&agent, &format!("{BASE_URL}/data/community.json"))?;
    let mut snapshot = parse_snapshot(
        &mods_json,
        &tracker_json,
        &community_json,
        util::now_epoch(),
    )?;
    snapshot.samples = fetch_text(&agent, &format!("{BASE_URL}/api/lab/samples"))
        .ok()
        .and_then(|body| serde_json::from_str::<LabSamples>(&body).ok());
    Ok(snapshot)
}

/// Normalize a GPU/CPU label for fuzzy token comparison against PortWatch names.
fn normalize_hw_tokens(raw: &str) -> Vec<String> {
    let lower = raw.to_lowercase();
    let mut cleaned = String::with_capacity(lower.len());
    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            cleaned.push(ch);
        } else {
            cleaned.push(' ');
        }
    }
    cleaned
        .split_whitespace()
        .filter(|tok| {
            !matches!(
                *tok,
                "amd"
                    | "ati"
                    | "radeon"
                    | "nvidia"
                    | "geforce"
                    | "intel"
                    | "graphics"
                    | "processor"
                    | "core"
                    | "cpu"
                    | "gpu"
                    | "navi"
                    | "laptop"
                    | "edition"
                    | "series"
                    | "with"
                    | "gb"
            )
        })
        .map(str::to_string)
        .collect()
}

fn gpu_match_score(user_gpu: &str, sample_gpu: &str) -> Option<f64> {
    let u = user_gpu.trim().to_lowercase();
    let s = sample_gpu.trim().to_lowercase();
    if u.is_empty() || s.is_empty() {
        return None;
    }
    // Exact substring match (e.g. "RX 9070 XT" in "AMD Radeon RX 9070/9070 XT/9070 GRE").
    if u == s {
        return Some(1.0);
    }
    if u.contains(&s) || s.contains(&u) {
        return Some(0.9);
    }
    let ut = normalize_hw_tokens(&u);
    let st = normalize_hw_tokens(&s);
    if ut.is_empty() || st.is_empty() {
        return None;
    }
    // Require exact model number token match (e.g. "9070", "4080", "5070", "7900").
    let u_num = ut.iter().find(|t| t.chars().all(|c| c.is_ascii_digit()) && t.len() >= 3);
    let s_num = st.iter().find(|t| t.chars().all(|c| c.is_ascii_digit()) && t.len() >= 3);
    if let (Some(un), Some(sn)) = (u_num, s_num) {
        if un != sn {
            return None;
        }
        let overlap = st.iter().filter(|t| ut.contains(t)).count() as f64;
        let denom = st.len().max(1) as f64;
        return Some((0.55 + 0.35 * (overlap / denom)).min(0.95));
    }
    None
}

fn weighted_median(pairs: &mut Vec<(f64, f64)>) -> Option<f64> {
    pairs.retain(|(v, w)| v.is_finite() && *v > 0.0 && w.is_finite() && *w > 0.0);
    if pairs.is_empty() {
        return None;
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = pairs.iter().map(|(_, w)| *w).sum();
    let half = total * 0.5;
    let mut acc = 0.0;
    for (v, w) in pairs.iter() {
        acc += *w;
        if acc >= half {
            return Some(*v);
        }
    }
    pairs.last().map(|(v, _)| *v)
}

/// Estimate expected FPS for `portwatch_id` using PortWatch's `/api/lab/samples`.
pub fn estimate_fps_for_build(
    samples: &LabSamples,
    portwatch_id: &str,
    gpu_name: &str,
    cpu_name: Option<&str>,
    ram_gb: Option<u64>,
    os: &str,
) -> Option<FpsEstimate> {
    let build = samples.builds.iter().find(|b| b.id == portwatch_id)?;
    let target_os_code = match os.to_ascii_lowercase().as_str() {
        "windows" => 1.0,
        "linux" => 2.0,
        _ => 0.0,
    };
    let cpu_tokens = cpu_name.map(normalize_hw_tokens).unwrap_or_default();
    let mut fps_pairs: Vec<(f64, f64)> = Vec::new();
    let mut low_pairs: Vec<(f64, f64)> = Vec::new();
    let mut best_gpu: Option<(f64, String)> = None;

    for row in &build.modes.on {
        if row.len() < 7 {
            continue;
        }
        let Some(gpu_idx) = row[0].map(|v| v as isize) else {
            continue;
        };
        let cpu_idx = row[1].map(|v| v as isize).unwrap_or(-1);
        let sample_ram = row[2].unwrap_or(0.0);
        let sample_os = row[3].unwrap_or(0.0);
        let reached = row[4].unwrap_or(0.0);
        let Some(fps) = row[5] else {
            continue;
        };
        let low = row[6].unwrap_or(0.0);
        if reached < 4.0 || !fps.is_finite() || fps <= 0.0 || gpu_idx < 0 {
            continue;
        }
        let Some(sample_gpu) = samples.gpus.get(gpu_idx as usize) else {
            continue;
        };
        let Some(gpu_sim) = gpu_match_score(gpu_name, sample_gpu) else {
            continue;
        };
        let mut weight = gpu_sim;
        if target_os_code > 0.0 {
            weight *= if (sample_os - target_os_code).abs() < 0.1 {
                1.0
            } else {
                0.25
            };
        }
        if let Some(target_ram) = ram_gb {
            if sample_ram > 0.0 && target_ram > 0 {
                let tr = target_ram.min(48) as f64;
                let sr = sample_ram.min(48.0);
                weight *= (tr.min(sr) / tr.max(sr)).clamp(0.4, 1.0);
            }
        }
        if !cpu_tokens.is_empty() && cpu_idx >= 0 {
            if let Some(sample_cpu) = samples.cpus.get(cpu_idx as usize) {
                let st = normalize_hw_tokens(sample_cpu);
                let hits = st.iter().filter(|t| cpu_tokens.contains(t)).count();
                if hits >= 2 {
                    weight *= 1.25;
                } else if hits == 1 {
                    weight *= 1.05;
                }
            }
        }
        fps_pairs.push((fps, weight));
        if low.is_finite() && low > 0.0 {
            low_pairs.push((low, weight));
        }
        if best_gpu
            .as_ref()
            .map(|(best, _)| gpu_sim > *best)
            .unwrap_or(true)
        {
            best_gpu = Some((gpu_sim, sample_gpu.clone()));
        }
    }

    if fps_pairs.is_empty() {
        return None;
    }
    let count = fps_pairs.len();
    let fps = weighted_median(&mut fps_pairs)?;
    let low_1pct = weighted_median(&mut low_pairs);
    Some(FpsEstimate {
        fps,
        low_1pct,
        samples: count,
        matched_gpu: best_gpu.map(|(_, g)| g),
    })
}

fn encode_query_plus(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Deep link into PortWatch's `/fps/` estimator pre-filled with the user's rig.
pub fn fps_url(
    build_id: &str,
    gpu: &str,
    cpu: Option<&str>,
    ram_gb: Option<u64>,
    os: &str,
) -> String {
    let os_lower = os.to_ascii_lowercase();
    let os_label = match os_lower.as_str() {
        "windows" => "Windows",
        "linux" => "Linux",
        _ => os.trim(),
    };
    let mut params = vec![format!("build={}", encode_query_plus(build_id))];
    if !gpu.trim().is_empty() {
        params.push(format!("gpu={}", encode_query_plus(gpu.trim())));
    }
    if let Some(cpu) = cpu.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!("cpu={}", encode_query_plus(cpu)));
    }
    if let Some(ram) = ram_gb {
        params.push(format!("ram={ram}"));
    }
    if !os_label.is_empty() {
        params.push(format!("os={}", encode_query_plus(os_label)));
    }
    format!("{BASE_URL}/fps/#{}", params.join("&"))
}

/// Return a fresh cached snapshot when possible, otherwise fetch all three
/// JSON files. On network failure an older cache is returned with a warning.
pub fn load(portwatch_dir: &Path, force: bool) -> Result<LoadResult, String> {
    let path = cache_path(portwatch_dir);
    let cached = read_cache(&path);
    if !force {
        if let Some(snapshot) = &cached {
            let schema_ok = snapshot.community.builds.is_empty()
                || (snapshot.community.builds.values().any(|b| b.lab.is_some())
                    && snapshot.samples.is_some());
            if util::now_epoch() - snapshot.fetched_at < TTL_SECS && schema_ok {
                return Ok(LoadResult {
                    snapshot: snapshot.clone(),
                    from_cache: true,
                    warning: None,
                });
            }
        }
    }
    match fetch_snapshot() {
        Ok(snapshot) => {
            if let Err(err) = write_cache(&path, &snapshot) {
                return Ok(LoadResult {
                    snapshot,
                    from_cache: false,
                    warning: Some(format!("cache not saved: {err}")),
                });
            }
            Ok(LoadResult {
                snapshot,
                from_cache: false,
                warning: None,
            })
        }
        Err(err) => match cached {
            Some(snapshot) => Ok(LoadResult {
                snapshot,
                from_cache: true,
                warning: Some(err),
            }),
            None => Err(err),
        },
    }
}

// --- mod releases and installs ------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstalledMod {
    pub mod_id: String,
    pub name: String,
    pub repo: String,
    pub tag: String,
    pub build_id: String,
    pub target: String,
    pub files: Vec<String>,
    pub installed_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstalledFile {
    pub mods: Vec<InstalledMod>,
}

impl InstalledFile {
    pub fn for_build<'a>(&'a self, build_id: &str) -> Vec<&'a InstalledMod> {
        self.mods
            .iter()
            .filter(|entry| entry.build_id == build_id)
            .collect()
    }

    pub fn has(&self, mod_id: &str, build_id: &str) -> bool {
        self.mods
            .iter()
            .any(|entry| entry.mod_id == mod_id && entry.build_id == build_id)
    }
}

pub fn read_installed(path: &Path) -> InstalledFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<InstalledFile>(&text).ok())
        .unwrap_or_default()
}

fn write_installed(path: &Path, installed: &InstalledFile) -> Result<(), String> {
    let value =
        serde_json::to_value(installed).map_err(|err| format!("serialize installs: {err}"))?;
    util::write_json_atomic(path, &value)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

fn parse_releases(payload: &str) -> Result<Vec<GhRelease>, String> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|err| format!("GitHub response is not JSON: {err}"))?;
    if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
        return Err(format!("GitHub API: {message}"));
    }
    serde_json::from_value(value)
        .map_err(|err| format!("GitHub response shape is unexpected: {err}"))
}

fn best_zip_asset_for(assets: &[Asset], prefer_linux: bool) -> Option<&Asset> {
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
        if prefer_linux {
            if name.contains("linux") {
                score += 3;
            } else if name.contains("win") {
                score -= 2;
            }
        } else if name.contains("win") {
            score += 2;
        } else if name.contains("linux") {
            score -= 2;
        }
        if name.contains("64") || name.contains("x86_64") || name.contains("x64") {
            score += 1;
        }
        if best.map(|(_, s)| score > s).unwrap_or(true) {
            best = Some((asset, score));
        }
    }
    best.map(|(asset, _)| asset)
}

/// Pick the newest release (stable before prerelease) that ships a zip asset.
#[allow(dead_code)]
pub fn select_release_asset(payload: &str) -> Result<Option<(String, Asset)>, String> {
    select_release_asset_for(payload, false)
}

pub fn select_release_asset_for(
    payload: &str,
    prefer_linux: bool,
) -> Result<Option<(String, Asset)>, String> {
    let releases = parse_releases(payload)?;
    for stable_only in [true, false] {
        for release in &releases {
            if stable_only && release.prerelease {
                continue;
            }
            if let Some(asset) = best_zip_asset_for(&release.assets, prefer_linux) {
                return Ok(Some((release.tag_name.clone(), asset.clone())));
            }
        }
    }
    Ok(None)
}

pub fn release_page_url(repo: &str) -> String {
    format!("https://github.com/{repo}/releases/latest")
}

pub fn repo_url(repo: &str) -> String {
    format!("https://github.com/{repo}")
}

#[allow(dead_code)]
pub fn fetch_latest_zip(repo: &str) -> Result<(String, Asset), String> {
    fetch_latest_zip_for(repo, false)
}

pub fn fetch_latest_zip_for(repo: &str, prefer_linux: bool) -> Result<(String, Asset), String> {
    let agent = agent();
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
    let payload = fetch_text(&agent, &url)?;
    select_release_asset_for(&payload, prefer_linux)?.ok_or_else(|| {
        format!("No .zip release asset for {repo}. Install it manually from the release page.")
    })
}

fn download_file(agent: &ureq::Agent, url: &str, dest: &Path) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    }
    let response = agent
        .get(url)
        .call()
        .map_err(|err| format!("download {url}: {err}"))?;
    let mut reader = response.into_body().into_reader();
    let mut file = File::create(dest).map_err(|err| format!("{}: {err}", dest.display()))?;
    std::io::copy(&mut reader, &mut file).map_err(|err| format!("write {}: {err}", dest.display()))
}

/// Extract a zip archive without allowing entries outside `dest`.
pub fn extract_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|err| format!("{}: {err}", dest.display()))?;
    let file = File::open(archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|err| format!("open {}: {err}", archive.display()))?;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|err| format!("read entry {index}: {err}"))?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        let out = dest.join(&name);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|err| format!("{}: {err}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        let mut outfile = File::create(&out).map_err(|err| format!("{}: {err}", out.display()))?;
        std::io::copy(&mut entry, &mut outfile)
            .map_err(|err| format!("write {}: {err}", out.display()))?;
    }
    Ok(())
}

fn list_files(root: &Path) -> Vec<String> {
    fn walk(current: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(read_dir) = fs::read_dir(current) else {
            return;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&path, root, out);
            } else if file_type.is_file() {
                if let Ok(relative) = path.strip_prefix(root) {
                    out.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    files
}

/// If the archive wrapped everything in one top-level folder, return its
/// contents root. Preserves PengVIn package folders (`<id>/mod.toml`) intact so
/// PengVIn's package loader discovers them by subfolder name.
pub fn content_root(extract_dir: &Path) -> PathBuf {
    let Ok(read_dir) = fs::read_dir(extract_dir) else {
        return extract_dir.to_path_buf();
    };
    let mut dirs = Vec::new();
    let mut files = 0usize;
    for entry in read_dir.flatten() {
        let name = entry.file_name();
        if name == "__MACOSX" {
            continue;
        }
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            dirs.push(entry.path());
        } else {
            files += 1;
        }
    }
    if dirs.len() == 1 && files == 0 {
        if dirs[0].join("mod.toml").is_file() {
            extract_dir.to_path_buf()
        } else {
            dirs.remove(0)
        }
    } else {
        extract_dir.to_path_buf()
    }
}

#[derive(Clone, Debug)]
pub struct InstallPlan {
    pub mod_id: String,
    pub name: String,
    pub repo: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub staging: PathBuf,
    pub content: PathBuf,
    pub files: Vec<String>,
    pub build_id: String,
    pub target: PathBuf,
}

/// Download the newest zip release for a mod into staging and list its files.
#[allow(dead_code)]
pub fn prepare_install(
    portwatch_dir: &Path,
    mod_id: &str,
    name: &str,
    repo: &str,
    build_id: &str,
    target: &Path,
) -> Result<InstallPlan, String> {
    prepare_install_for(portwatch_dir, mod_id, name, repo, build_id, target, false)
}

pub fn prepare_install_for(
    portwatch_dir: &Path,
    mod_id: &str,
    name: &str,
    repo: &str,
    build_id: &str,
    target: &Path,
    prefer_linux: bool,
) -> Result<InstallPlan, String> {
    let (tag, asset) = fetch_latest_zip_for(repo, prefer_linux)?;
    let staging = staging_dir(portwatch_dir, mod_id);
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|err| format!("{}: {err}", staging.display()))?;
    }
    fs::create_dir_all(&staging).map_err(|err| format!("{}: {err}", staging.display()))?;
    let archive = staging.join("download.zip");
    let agent = agent();
    let size = download_file(&agent, &asset.browser_download_url, &archive)?;
    let extracted = staging.join("files");
    extract_zip(&archive, &extracted)?;
    let content = content_root(&extracted);
    let files = list_files(&content);
    if files.is_empty() {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("{}: the archive has no files", asset.name));
    }
    Ok(InstallPlan {
        mod_id: mod_id.to_string(),
        name: name.to_string(),
        repo: repo.to_string(),
        tag,
        asset_name: asset.name,
        asset_size: if asset.size > 0 { asset.size } else { size },
        staging,
        content,
        files,
        build_id: build_id.to_string(),
        target: target.to_path_buf(),
    })
}

/// Files in the plan that already exist under `target`.
pub fn conflicts(plan: &InstallPlan, target: &Path) -> Vec<String> {
    plan.files
        .iter()
        .filter(|relative| target.join(relative).exists())
        .cloned()
        .collect()
}

fn is_valid_pengvin_mod_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

/// Extract PengVIn native package/library IDs from a relative file list:
/// `<id>/mod.toml` package directories and loose top-level `<id>.so` files.
pub fn detect_pengvin_mod_ids(files: &[String], include_loose_so: bool) -> Vec<String> {
    let mut ids = Vec::new();
    for rel in files {
        let normalized = rel.replace('\\', "/");
        let parts: Vec<&str> = normalized.split('/').collect();
        if parts.len() == 2 && parts[1] == "mod.toml" && is_valid_pengvin_mod_id(parts[0]) {
            ids.push(parts[0].to_string());
        } else if include_loose_so && parts.len() == 1 && parts[0].ends_with(".so") {
            let stem = parts[0].trim_end_matches(".so");
            if is_valid_pengvin_mod_id(stem) {
                ids.push(stem.to_string());
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

fn format_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        key.to_string()
    } else {
        format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// Atomically update `[enabled]` entries in `<mods_root>/.pengvin/state.toml`.
/// Passing `Some(true)` enables the listed mod IDs; `None` removes them.
pub fn update_pengvin_state_toml(
    mods_root: &Path,
    ids: &[String],
    set_to: Option<bool>,
) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let state_dir = mods_root.join(".pengvin");
    let state_path = state_dir.join("state.toml");
    let existing = fs::read_to_string(&state_path).unwrap_or_default();

    let mut enabled_map: BTreeMap<String, bool> = BTreeMap::new();
    let mut other_lines: Vec<String> = Vec::new();
    let mut in_enabled = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_enabled = trimmed == "[enabled]";
            if !in_enabled {
                other_lines.push(line.to_string());
            }
            continue;
        }
        if in_enabled {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((raw_k, raw_v)) = trimmed.split_once('=') {
                let k = raw_k
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .to_string();
                let v_str = raw_v.split('#').next().unwrap_or("").trim();
                if v_str == "true" || v_str == "false" {
                    enabled_map.insert(k, v_str == "true");
                    continue;
                }
            }
        }
        other_lines.push(line.to_string());
    }

    for id in ids {
        if !is_valid_pengvin_mod_id(id) {
            continue;
        }
        match set_to {
            Some(val) => {
                enabled_map.insert(id.clone(), val);
            }
            None => {
                enabled_map.remove(id);
            }
        }
    }

    let mut out = String::new();
    if !enabled_map.is_empty() {
        out.push_str("[enabled]\n");
        for (k, v) in &enabled_map {
            out.push_str(&format!("{} = {}\n", format_toml_key(k), v));
        }
    }
    let extra = other_lines.join("\n");
    let extra_trimmed = extra.trim();
    if !extra_trimmed.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(extra_trimmed);
        out.push('\n');
    }

    fs::create_dir_all(&state_dir).map_err(|err| format!("{}: {err}", state_dir.display()))?;
    let tmp = state_dir.join(format!(
        ".state.toml.tmp.{}.{}",
        std::process::id(),
        util::now_nanos()
    ));
    fs::write(&tmp, out.as_bytes()).map_err(|err| format!("{}: {err}", tmp.display()))?;
    fs::rename(&tmp, &state_path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("{}: {err}", state_path.display())
    })
}

/// Copy the staged files into `target` and record them for uninstall.
pub fn apply_install(
    plan: &InstallPlan,
    target: &Path,
    installed_path: &Path,
) -> Result<InstalledMod, String> {
    if plan.files.is_empty() {
        return Err("nothing to install".to_string());
    }
    fs::create_dir_all(target).map_err(|err| format!("{}: {err}", target.display()))?;
    if let Ok(entries) = fs::read_dir(&plan.content) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == "__MACOSX" {
                continue;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                let dir_dest = target.join(name);
                fs::create_dir_all(&dir_dest)
                    .map_err(|err| format!("{}: {err}", dir_dest.display()))?;
            }
        }
    }
    for relative in &plan.files {
        let source = plan.content.join(relative);
        let destination = target.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        fs::copy(&source, &destination)
            .map_err(|err| format!("copy {}: {err}", destination.display()))?;
    }
    let is_pengvin = plan.build_id == "pengvin";
    let pengvin_ids = detect_pengvin_mod_ids(&plan.files, is_pengvin);
    if !pengvin_ids.is_empty()
        && (is_pengvin || plan.files.iter().any(|f| f.ends_with("/mod.toml")))
    {
        let _ = update_pengvin_state_toml(target, &pengvin_ids, Some(true));
    }
    let entry = InstalledMod {
        mod_id: plan.mod_id.clone(),
        name: plan.name.clone(),
        repo: plan.repo.clone(),
        tag: plan.tag.clone(),
        build_id: plan.build_id.clone(),
        target: target.to_string_lossy().into_owned(),
        files: plan.files.clone(),
        installed_at: util::now_epoch(),
    };
    let mut installed = read_installed(installed_path);
    installed.mods.retain(|existing| {
        !(existing.mod_id == entry.mod_id && existing.build_id == entry.build_id)
    });
    installed.mods.push(entry.clone());
    write_installed(installed_path, &installed)?;
    let _ = fs::remove_dir_all(&plan.staging);
    Ok(entry)
}

/// Remove the files recorded for a mod and drop its manifest entry.
pub fn uninstall(installed_path: &Path, mod_id: &str, build_id: &str) -> Result<usize, String> {
    let mut installed = read_installed(installed_path);
    let Some(index) = installed
        .mods
        .iter()
        .position(|entry| entry.mod_id == mod_id && entry.build_id == build_id)
    else {
        return Err("mod is not recorded as installed".to_string());
    };
    let entry = installed.mods.remove(index);
    let target = PathBuf::from(&entry.target);
    let mut removed = 0usize;
    for relative in &entry.files {
        let path = target.join(relative);
        let inside = path
            .canonicalize()
            .ok()
            .zip(target.canonicalize().ok())
            .map(|(path, root)| path.starts_with(&root))
            .unwrap_or(false);
        if !inside {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
        if let Some(parent) = path.parent() {
            prune_empty_dirs(parent, &target);
        }
    }
    let pengvin_ids = detect_pengvin_mod_ids(&entry.files, entry.build_id == "pengvin");
    if !pengvin_ids.is_empty() && target.join(".pengvin").join("state.toml").is_file() {
        let _ = update_pengvin_state_toml(&target, &pengvin_ids, None);
    }
    write_installed(installed_path, &installed)?;
    Ok(removed)
}

fn prune_empty_dirs(dir: &Path, root: &Path) {
    let mut current = dir.to_path_buf();
    while current.starts_with(root) && current != root {
        if fs::remove_dir(&current).is_err() {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent.to_path_buf();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_date_trims_timestamps() {
        assert_eq!(short_date("2026-11-23T14:36:00Z"), "2026-11-23");
        assert_eq!(short_date("2026-12-08"), "2026-12-08");
    }

    #[test]
    fn release_asset_prefers_stable_zip() {
        let payload = r#"[
            {"tag_name": "v2-beta", "prerelease": true, "assets": [
                {"name": "mod-win64.zip", "browser_download_url": "https://example.invalid/beta.zip", "size": 10}
            ]},
            {"tag_name": "v1", "prerelease": false, "assets": [
                {"name": "source.zip", "browser_download_url": "https://example.invalid/source.zip", "size": 1},
                {"name": "mod-win64.zip", "browser_download_url": "https://example.invalid/win.zip", "size": 20},
                {"name": "mod-linux.tar.gz", "browser_download_url": "https://example.invalid/linux.tar.gz", "size": 30}
            ]}
        ]"#;
        let (tag, asset) = select_release_asset(payload).unwrap().unwrap();
        assert_eq!(tag, "v1");
        assert_eq!(asset.name, "mod-win64.zip");
        assert_eq!(
            asset.browser_download_url,
            "https://example.invalid/win.zip"
        );
    }

    #[test]
    fn release_asset_reports_api_errors() {
        let err = select_release_asset(r#"{"message": "API rate limit exceeded"}"#).unwrap_err();
        assert!(err.contains("rate limit"));
    }

    #[test]
    fn content_root_unwraps_single_folder() {
        let temp = util::TempDir::new("pw-root");
        let single = temp.path.join("single");
        fs::create_dir_all(single.join("nested")).unwrap();
        fs::write(single.join("nested/plugin.dll"), b"x").unwrap();
        assert_eq!(content_root(&single), single.join("nested"));

        let flat = temp.path.join("flat");
        fs::create_dir_all(&flat).unwrap();
        fs::write(flat.join("plugin.dll"), b"x").unwrap();
        assert_eq!(content_root(&flat), flat);

        // PengVIn `<id>/mod.toml` single-folder packages must NOT be unwrapped.
        let pv_pkg = temp.path.join("pv");
        fs::create_dir_all(pv_pkg.join("custom-radio")).unwrap();
        fs::write(pv_pkg.join("custom-radio/mod.toml"), b"name = \"CR\"\n").unwrap();
        fs::write(pv_pkg.join("custom-radio/libcustom_radio.so"), b"ELF").unwrap();
        assert_eq!(content_root(&pv_pkg), pv_pkg);
    }

    #[test]
    fn pengvin_mod_install_auto_enables_and_uninstall_cleans_state() {
        let payload = r#"[
            {"tag_name": "v0.2.5", "prerelease": false, "assets": [
                {"name": "custom-radio-win64.zip", "browser_download_url": "https://example.invalid/win.zip", "size": 10},
                {"name": "custom-radio-linux-x86_64.zip", "browser_download_url": "https://example.invalid/linux.zip", "size": 20}
            ]}
        ]"#;
        let (_, win_asset) = select_release_asset_for(payload, false).unwrap().unwrap();
        assert_eq!(win_asset.name, "custom-radio-win64.zip");
        let (_, linux_asset) = select_release_asset_for(payload, true).unwrap().unwrap();
        assert_eq!(linux_asset.name, "custom-radio-linux-x86_64.zip");

        let temp = util::TempDir::new("pw-pengvin");
        let portwatch_dir = temp.path.join("portwatch");
        let staging = portwatch_dir.join("staging/pengvin-custom-radio");
        let content = staging.join("files");
        fs::create_dir_all(content.join("custom-radio")).unwrap();
        fs::create_dir_all(content.join("Custom Radio Music")).unwrap();
        fs::write(
            content.join("custom-radio/mod.toml"),
            b"name = \"Custom Radio\"\nenabled = false\nabi = \"1.4\"\n",
        )
        .unwrap();
        fs::write(content.join("custom-radio/libcustom_radio.so"), b"ELF").unwrap();

        let target = temp.path.join("PengVIn/mods");
        let plan = InstallPlan {
            mod_id: "pengvin-custom-radio".to_string(),
            name: "PengVIn Custom Radio".to_string(),
            repo: "Atitla/pengvin-custom-radio".to_string(),
            tag: "v0.2.5".to_string(),
            asset_name: "custom-radio-linux-x86_64.zip".to_string(),
            asset_size: 20,
            staging,
            content,
            files: vec![
                "custom-radio/mod.toml".to_string(),
                "custom-radio/libcustom_radio.so".to_string(),
            ],
            build_id: "pengvin".to_string(),
            target: target.clone(),
        };

        let inst_path = installed_path(&portwatch_dir);
        apply_install(&plan, &target, &inst_path).unwrap();
        assert!(target.join("custom-radio/mod.toml").is_file());
        assert!(target.join("custom-radio/libcustom_radio.so").is_file());
        assert!(target.join("Custom Radio Music").is_dir());
        let state_toml = fs::read_to_string(target.join(".pengvin/state.toml")).unwrap();
        assert!(state_toml.contains("[enabled]"));
        assert!(state_toml.contains("custom-radio = true"));

        // Preserves sibling mod states across uninstall.
        update_pengvin_state_toml(&target, &["other-mod".to_string()], Some(false)).unwrap();
        let removed = uninstall(&inst_path, "pengvin-custom-radio", "pengvin").unwrap();
        assert_eq!(removed, 2);
        assert!(!target.join("custom-radio").exists());
        let state_after = fs::read_to_string(target.join(".pengvin/state.toml")).unwrap();
        assert!(!state_after.contains("custom-radio"));
        assert!(state_after.contains("other-mod = false"));
    }

    #[test]
    fn extract_zip_rejects_parent_paths() {
        let temp = util::TempDir::new("pw-zip");
        let archive = temp.path.join("mod.zip");
        {
            let file = File::create(&archive).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("../escape.dll", options).unwrap();
            use std::io::Write;
            writer.write_all(b"nope").unwrap();
            writer.start_file("wrap/plugin.dll", options).unwrap();
            writer.write_all(b"ok").unwrap();
            writer.finish().unwrap();
        }
        let dest = temp.path.join("out");
        extract_zip(&archive, &dest).unwrap();
        assert!(dest.join("wrap/plugin.dll").is_file());
        assert!(!temp.path.join("escape.dll").exists());
    }

    #[test]
    fn apply_and_uninstall_mod() {
        let temp = util::TempDir::new("pw-install");
        let portwatch_dir = temp.path.join("portwatch");
        let staging = portwatch_dir.join("staging/test-mod");
        let content = staging.join("files");
        fs::create_dir_all(content.join("sub")).unwrap();
        fs::write(content.join("plugin.dll"), b"dll").unwrap();
        fs::write(content.join("sub/config.ini"), b"cfg").unwrap();
        let plan = InstallPlan {
            mod_id: "test-mod".to_string(),
            name: "Test Mod".to_string(),
            repo: "owner/repo".to_string(),
            tag: "v1".to_string(),
            asset_name: "test.zip".to_string(),
            asset_size: 3,
            staging: staging.clone(),
            content: content.clone(),
            files: vec!["plugin.dll".to_string(), "sub/config.ini".to_string()],
            build_id: "vodka".to_string(),
            target: temp.path.join("mods"),
        };
        let target = temp.path.join("mods");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("plugin.dll"), b"old").unwrap();
        assert_eq!(conflicts(&plan, &target), vec!["plugin.dll".to_string()]);

        let installed_path = installed_path(&portwatch_dir);
        let entry = apply_install(&plan, &target, &installed_path).unwrap();
        assert_eq!(entry.files.len(), 2);
        assert_eq!(fs::read(target.join("plugin.dll")).unwrap(), b"dll");
        assert!(target.join("sub/config.ini").is_file());
        assert!(!staging.exists());
        let saved = read_installed(&installed_path);
        assert!(saved.has("test-mod", "vodka"));
        assert_eq!(saved.for_build("vodka").len(), 1);

        let removed = uninstall(&installed_path, "test-mod", "vodka").unwrap();
        assert_eq!(removed, 2);
        assert!(!target.join("plugin.dll").exists());
        assert!(!target.join("sub").exists());
        assert!(target.is_dir());
        assert!(!read_installed(&installed_path).has("test-mod", "vodka"));
    }

    #[test]
    fn mod_entry_matching_and_works() {
        let entry: ModEntry = serde_json::from_str(
            r#"{
                "id": "vice-patch",
                "name": "Vice Patch",
                "repo": "HexAbyss/vice-patch",
                "category": "fixes",
                "gh": {"description": "Fixes and small additions for GTA VI on Vodka", "stars": 7, "release": {"tag": "v0.1.0-alpha", "at": "2026-12-17T08:45:06Z"}},
                "works": [{"build": "vodka", "name": "vodka", "yes": 1, "n": 1, "dev": true}]
            }"#,
        )
        .unwrap();
        assert!(entry.matches("vice vodka"));
        assert!(!entry.matches("multiplayer"));
        assert_eq!(entry.stars(), 7);
        assert_eq!(entry.release_tag(), Some("v0.1.0-alpha"));
        let works = entry.works_on("vodka").unwrap();
        assert_eq!(works.yes, 1);
        assert!(entry.works_on("cnf").is_none());
    }

    #[test]
    fn snapshot_parses_and_flags_builds() {
        let mods = r#"{"updated": "2026-12-17T10:25:36.837Z", "testers": 218, "mods": []}"#;
        let tracker = r#"{
            "updated": "2026-12-17T09:17:29.539Z",
            "exe": {"status": "released", "expected": "2026-11-23", "releasedAt": "2026-11-23T14:36:00Z"},
            "news": [{"id": "n1", "date": "2026-12-11", "category": "Takedown", "title": "Take-Two notice", "dek": "Cloudflare notice"}],
            "nukedBuilds": [{"lab": "victory-nvidia", "name": "VIctory-NVIDIA", "at": "2026-12-01", "cause": "dmca"}],
            "dmca": [{"date": "2026-12-15", "url": "https://example.invalid/dmca", "tracked": ["kelvaroq"]}]
        }"#;
        let community = r#"{
            "updated": "2026-12-17T10:00:00Z",
            "builds": {
                "vodka": {
                    "name": "vodka",
                    "status": "testing",
                    "testers": 625,
                    "fpsRange": [28.1, 29.5],
                    "features": {"lighting": null, "water": 0.9},
                    "byVendor": {"AMD": {"reports": 95, "fps": 30.3}},
                    "byOs": {"Linux": {"reports": 18, "fps": 30.4}}
                }
            }
        }"#;
        let snapshot = parse_snapshot(mods, tracker, community, 100).unwrap();
        assert_eq!(snapshot.exe_line(), "Exe released 2026-11-23");
        assert_eq!(snapshot.latest_news().unwrap().title, "Take-Two notice");
        assert!(snapshot.build_alerts("vodka").is_empty());
        let alerts = snapshot.build_alerts("victory-nvidia");
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].text.contains("taken down"));
        let alerts = snapshot.build_alerts("kelvaroq");
        assert_eq!(alerts.len(), 1);
        assert_eq!(
            alerts[0].url.as_deref(),
            Some("https://example.invalid/dmca")
        );
        let stats = &snapshot.community.builds["vodka"];
        assert_eq!(stats.vendor_fps("AMD"), Some(30.3));
        assert_eq!(stats.os_fps("Linux"), Some(30.4));
        assert_eq!(stats.fps_range.as_ref().unwrap()[0], 28.1);
        assert_eq!(stats.features.len(), 1);
        assert_eq!(stats.features.get("water"), Some(&0.9));
    }

    #[test]
    fn efforts_parse_and_join_community() {
        let mods = r#"{"updated": "", "testers": 0, "mods": []}"#;
        let tracker = r#"{
            "updated": "2026-12-17T09:00:00Z",
            "exe": {"status": "released"},
            "news": [],
            "nukedBuilds": [],
            "dmca": [],
            "efforts": [
                {
                    "id": "kelvaroq",
                    "name": "Kelvaroq",
                    "repo": "fablinoo/kelvaroq",
                    "branch": "main",
                    "tier": "tracked",
                    "gpu": ["NVIDIA"],
                    "approach": "Compatibility layer",
                    "target": "GTA VI only",
                    "summary": "Public Rust runtime.",
                    "highlights": [],
                    "blockers": [],
                    "gta": {"loads": 1, "boots": 1, "menu": 1, "world": 1, "playable": 1, "story": 0.25, "render": 0.25, "fps": 10, "stability": 0.8},
                    "stats": {"stars": 183, "forks": 19, "openIssues": 5, "pushedAt": "2026-12-16T15:58:21Z", "archived": false}
                }
            ]
        }"#;
        let community = r#"{
            "updated": "",
            "builds": {"kelvaroq": {"name": "Kelvaroq", "status": "testing", "testers": 55, "fpsRange": [20.2, 23.4]}}
        }"#;
        let snapshot = parse_snapshot(mods, tracker, community, 100).unwrap();
        assert_eq!(snapshot.tracker.efforts.len(), 1);
        let effort = snapshot.effort("kelvaroq").unwrap();
        assert_eq!(effort.name, "Kelvaroq");
        assert_eq!(effort.repo.as_deref(), Some("fablinoo/kelvaroq"));
        assert_eq!(
            effort.repo_url().as_deref(),
            Some("https://github.com/fablinoo/kelvaroq")
        );
        assert_eq!(effort.stats.stars, 183);
        assert_eq!(effort.gta.fps, 10.0);
        let stats = snapshot.build_stats("kelvaroq").unwrap();
        assert_eq!(stats.status, "testing");
        assert_eq!(stats.testers, 55);
        assert!(snapshot.effort("nope").is_none());
        assert!(snapshot.build_stats("nope").is_none());
    }

    #[test]
    fn cache_round_trip_avoids_network() {
        let temp = util::TempDir::new("pw-cache");
        let dir = temp.path.join("portwatch");
        let snapshot = Snapshot {
            fetched_at: util::now_epoch(),
            ..Default::default()
        };
        write_cache(&cache_path(&dir), &snapshot).unwrap();
        let loaded = load(&dir, false).unwrap();
        assert!(loaded.from_cache);
        assert!(loaded.warning.is_none());
    }

    #[test]
    #[ignore = "hits portwatch-vi.xyz"]
    fn live_fetch_parses_real_data() {
        let temp = util::TempDir::new("pw-live");
        let dir = temp.path.join("portwatch");
        let loaded = load(&dir, true).expect("live PortWatch fetch");
        assert!(loaded.warning.is_none());
        assert!(loaded.snapshot.mods.mods.len() > 50);
        assert!(!loaded.snapshot.tracker.news.is_empty());
        assert!(loaded.snapshot.community.builds.contains_key("vodka"));
        assert!(cache_path(&dir).is_file());
    }
}
