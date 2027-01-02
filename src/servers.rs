//! Public server list of AmericasM (<https://americasm.tech>), a separate
//! multiplayer program for Windows, and the link that opens one of its servers.
//!
//! The list is only requested from the Servers page. Lucid does not bundle or
//! download AmericasM; joining hands an `americasm://` link to the copy that is
//! already installed. Server names, descriptions and tags are written by the
//! server owners, so they are shortened and stripped before they are shown, and
//! only an id of the exact expected form is ever put into a link.

use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const SITE_URL: &str = "https://americasm.tech";
const LIST_URL: &str = "https://americasm.tech/v1/directory";
/// A list younger than this is shown again without a new request.
const FRESH: Duration = Duration::from_secs(60);
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SERVERS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub players: u32,
    /// 0 when the server does not say how many places it has.
    pub max_players: u32,
    pub whitelisted: bool,
}

impl Server {
    pub fn is_full(&self) -> bool {
        self.max_players > 0 && self.players >= self.max_players
    }

    pub fn matches(&self, query: &str) -> bool {
        let haystack =
            format!("{} {} {}", self.name, self.tags.join(" "), self.description).to_lowercase();
        query
            .to_lowercase()
            .split_whitespace()
            .all(|token| haystack.contains(token))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListError {
    Offline,
    BadAnswer,
}

impl ListError {
    pub fn text(self) -> &'static str {
        match self {
            ListError::Offline => "americasm.tech could not be reached. Check your connection.",
            ListError::BadAnswer => "americasm.tech answered, but not with a server list.",
        }
    }
}

/// What the Servers page shows. Nothing is requested until it is opened.
#[derive(Clone, Debug, Default)]
pub struct ServersView {
    pub list: Option<Vec<Server>>,
    pub fetched_at: Option<Instant>,
    pub error: Option<ListError>,
    pub loading: bool,
    /// `None` until the page was opened once.
    pub installed: Option<bool>,
    pub query: String,
}

impl ServersView {
    pub fn is_fresh(&self) -> bool {
        self.error.is_none()
            && self.list.is_some()
            && self.fetched_at.is_some_and(|at| at.elapsed() < FRESH)
    }

    /// A failed refresh keeps the previous list next to the error.
    pub fn loaded(&mut self, result: Result<Vec<Server>, ListError>) {
        match result {
            Ok(list) => {
                self.list = Some(list);
                self.fetched_at = Some(Instant::now());
                self.error = None;
            }
            Err(err) => self.error = Some(err),
        }
    }
}

fn is_server_id(id: &str) -> bool {
    id.strip_prefix("cta:").is_some_and(|hex| {
        hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub fn join_link(id: &str) -> Option<String> {
    is_server_id(id).then(|| format!("americasm://connect/{id}"))
}

/// One line of at most `max_chars`, without control characters or the invisible
/// ones that can reorder or hide text.
fn clean(text: &str, max_chars: usize) -> String {
    let visible: String = text
        .chars()
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .filter(|c| {
            !matches!(c,
                '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect();
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max_chars {
        return line;
    }
    let cut: String = line.chars().take(max_chars.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}

fn parse_server(entry: &Value) -> Option<Server> {
    let id = entry["server_id"].as_str().filter(|id| is_server_id(id))?;
    let name = clean(entry["name"].as_str()?, 70);
    if name.is_empty() {
        return None;
    }
    let count = |key: &str| entry[key].as_u64().filter(|n| *n <= 100_000).unwrap_or(0) as u32;
    Some(Server {
        id: id.to_string(),
        name,
        description: clean(entry["description"].as_str().unwrap_or(""), 160),
        tags: entry["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|tag| clean(tag, 24))
            .filter(|tag| !tag.is_empty())
            .take(6)
            .collect(),
        players: count("players"),
        max_players: count("max_players"),
        whitelisted: entry["whitelisted"].as_bool().unwrap_or(false),
    })
}

/// Fullest servers first. Entries that are not well formed are left out.
fn parse_list(body: &[u8]) -> Result<Vec<Server>, ListError> {
    let entries: Vec<Value> = serde_json::from_slice(body).map_err(|_| ListError::BadAnswer)?;
    let mut seen = HashSet::new();
    let mut servers: Vec<Server> = entries
        .iter()
        .filter_map(parse_server)
        .filter(|server| seen.insert(server.id.clone()))
        .collect();
    servers.sort_by_key(|server| std::cmp::Reverse(server.players));
    servers.truncate(MAX_SERVERS);
    Ok(servers)
}

pub fn fetch() -> Result<Vec<Server>, ListError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(concat!("lucid/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(Duration::from_secs(20)))
        .https_only(true)
        .max_redirects(0)
        .build()
        .into();
    let mut response = agent.get(LIST_URL).call().map_err(|err| match err {
        ureq::Error::StatusCode(_) | ureq::Error::TooManyRedirects => ListError::BadAnswer,
        _ => ListError::Offline,
    })?;
    if response.status().as_u16() != 200 {
        return Err(ListError::BadAnswer);
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|err| match err {
            ureq::Error::BodyExceedsLimit(_) => ListError::BadAnswer,
            _ => ListError::Offline,
        })?;
    parse_list(&body)
}

/// The program in a registered link command such as
/// `"C:\Games\AmericasM.exe" --connect-uri "%1"`.
#[cfg_attr(not(windows), allow(dead_code))]
fn program_of(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"')?.0,
        None => command.split_whitespace().next()?,
    };
    (!program.is_empty()).then(|| PathBuf::from(program))
}

/// Whether Windows knows a program for `americasm://` links and it still exists.
#[cfg(windows)]
pub fn installed() -> bool {
    link_command("americasm")
        .as_deref()
        .and_then(program_of)
        .is_some_and(|program| program.is_file())
}

/// AmericasM's game client only exists for Windows.
#[cfg(not(windows))]
pub fn installed() -> bool {
    false
}

#[cfg(windows)]
fn link_command(scheme: &str) -> Option<String> {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }
    const HKEY_CLASSES_ROOT: *mut c_void = 0x8000_0000_u32 as i32 as isize as *mut c_void;
    // REG_SZ, or REG_EXPAND_SZ with its variables expanded.
    const RRF_RT_REG_SZ: u32 = 0x2;

    let sub_key: Vec<u16> = format!("{scheme}\\shell\\open\\command\0")
        .encode_utf16()
        .collect();
    let mut data = [0_u16; 2048];
    let mut size = std::mem::size_of_val(&data) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            sub_key.as_ptr(),
            std::ptr::null(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let end = data.iter().position(|unit| *unit == 0)?;
    Some(String::from_utf16_lossy(&data[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u32) -> String {
        format!("cta:{n:032x}")
    }

    fn parse(list: Value) -> Vec<Server> {
        parse_list(list.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn list_puts_the_fullest_server_first() {
        let servers = parse(json!([
            {"server_id": id(1), "name": "Quiet", "players": 0, "max_players": 64, "tags": ["rp"]},
            {"server_id": id(2), "name": "Busy", "description": "Serious RP", "players": 6,
             "max_players": 6, "tags": ["rp", 7, "", "eu"], "whitelisted": true},
        ]));
        assert_eq!(
            servers[0],
            Server {
                id: id(2),
                name: "Busy".to_string(),
                description: "Serious RP".to_string(),
                tags: vec!["rp".to_string(), "eu".to_string()],
                players: 6,
                max_players: 6,
                whitelisted: true,
            }
        );
        assert!(servers[0].is_full());
        assert_eq!(servers[1].name, "Quiet");
        assert!(!servers[1].is_full());
    }

    #[test]
    fn malformed_entries_are_left_out_and_a_non_list_is_an_error() {
        let servers = parse(json!([
            null, "text", {},
            {"server_id": "cta:../../x", "name": "Path"},
            {"server_id": id(1)},
            {"server_id": id(2), "name": " \u{202e}\n"},
            {"server_id": id(3), "name": "Kept", "players": -4, "max_players": "64",
             "tags": "rp", "description": 7, "whitelisted": "yes"},
            {"server_id": id(3), "name": "Same id again"},
        ]));
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "Kept");
        assert_eq!((servers[0].players, servers[0].max_players), (0, 0));
        assert!(!servers[0].is_full() && !servers[0].whitelisted);
        for body in ["", "{\"error\": 1}", "<html>"] {
            assert_eq!(parse_list(body.as_bytes()), Err(ListError::BadAnswer));
        }
    }

    #[test]
    fn server_texts_become_one_short_plain_line() {
        assert_eq!(clean("a\u{0}b\r\n\t c\u{202e}d\u{200b}", 80), "a b cd");
        assert_eq!(clean("abcdefgh", 6), "abc...");
        assert_eq!(clean("\u{1f334}\u{1f334}", 2), "\u{1f334}\u{1f334}");
    }

    #[test]
    fn only_an_exact_id_becomes_a_link() {
        assert_eq!(
            join_link(&id(10)).as_deref(),
            Some("americasm://connect/cta:0000000000000000000000000000000a")
        );
        for bad in [
            String::new(),
            "cta:1".to_string(),
            id(10).to_uppercase(),
            format!("{} ", id(1)),
            format!("{}&x=1", id(1)),
            format!("{}\" --x", id(1)),
        ] {
            assert_eq!(join_link(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn search_needs_every_word_somewhere() {
        let server = &parse(json!([
            {"server_id": id(1), "name": "Leonida RolePlay", "tags": ["deutsch"], "description": "Voice chat"},
        ]))[0];
        assert!(server.matches(""));
        assert!(server.matches("ROLEPLAY deutsch voice"));
        assert!(!server.matches("roleplay english"));
    }

    #[test]
    fn a_failed_refresh_keeps_the_list_and_is_not_fresh() {
        let mut view = ServersView::default();
        assert!(!view.is_fresh());
        view.loaded(Ok(Vec::new()));
        assert!(view.is_fresh());
        view.loaded(Err(ListError::Offline));
        assert!(!view.is_fresh());
        assert_eq!(view.list, Some(Vec::new()));
    }

    #[test]
    fn link_command_yields_its_program() {
        assert_eq!(
            program_of(r#""C:\A b\AmericasM.exe" --connect-uri "%1""#),
            Some(PathBuf::from(r"C:\A b\AmericasM.exe"))
        );
        assert_eq!(
            program_of(r"C:\AmericasM.exe %1"),
            Some(PathBuf::from(r"C:\AmericasM.exe"))
        );
        for bad in ["", "  ", "\"", "\"\" %1"] {
            assert_eq!(program_of(bad), None, "{bad:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn link_command_reads_the_registry() {
        // Every Windows has this class for .bat files, and none with the second name.
        assert!(link_command("batfile").is_some_and(|command| command.contains("%1")));
        assert_eq!(link_command("lucid-no-such-scheme"), None);
    }

    /// Needs the network: `cargo test live_list -- --ignored --nocapture`.
    #[test]
    #[ignore = "asks americasm.tech for the real list"]
    fn live_list() {
        let servers = fetch().unwrap();
        println!(
            "{} servers, AmericasM installed: {}",
            servers.len(),
            installed()
        );
        assert!(servers.iter().all(|server| join_link(&server.id).is_some()));
    }
}
