//! Minimal Discord Rich Presence client over the local IPC socket.
//!
//! Discord exposes `$XDG_RUNTIME_DIR/discord-ipc-N` (or the Flatpak app path).
//! The protocol is an 8-byte little-endian header (opcode, length) followed by
//! JSON. This holds the connection open so the activity stays visible.

use crate::{util, Event};
use eframe::egui;
use serde_json::{json, Value};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;

pub fn spawn(
    client_id: String,
    details: String,
    state_text: String,
    activity_pid: u32,
    tx: Sender<Event>,
    ctx: egui::Context,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || run(client_id, details, state_text, activity_pid, tx, ctx, stop));
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) -> bool {
    let step = Duration::from_millis(100);
    let mut elapsed = Duration::ZERO;
    while elapsed < duration {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let chunk = (duration - elapsed).min(step);
        std::thread::sleep(chunk);
        elapsed += chunk;
    }
    !stop.load(Ordering::Relaxed)
}

fn run(
    client_id: String,
    details: String,
    state_text: String,
    activity_pid: u32,
    tx: Sender<Event>,
    ctx: egui::Context,
    stop: Arc<AtomicBool>,
) {
    let mut waiting_logged = false;
    while !stop.load(Ordering::Relaxed) {
        let Some((socket_path, stream)) = connect_socket() else {
            if !waiting_logged {
                let _ = tx.send(Event::Log(
                    "[drpc] Discord is not running; waiting for its IPC socket".to_string(),
                ));
                let _ = tx.send(Event::DrpcActive(false));
                ctx.request_repaint();
                waiting_logged = true;
            }
            if !sleep_interruptible(&stop, Duration::from_secs(5)) {
                break;
            }
            continue;
        };

        match handshake_and_set(
            stream,
            &client_id,
            &details,
            &state_text,
            activity_pid,
        ) {
            Ok(mut stream) => {
                // waiting_logged stays true until a connection is established.
                let _ = tx.send(Event::Log(format!(
                    "[drpc] Rich Presence active on {}",
                    socket_path.display()
                )));
                let _ = tx.send(Event::DrpcActive(true));
                ctx.request_repaint();
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                clear_and_close(&mut stream, activity_pid);
                let _ = tx.send(Event::Log(
                    "[drpc] Rich Presence cleared (game stopped)".to_string(),
                ));
                let _ = tx.send(Event::DrpcActive(false));
                ctx.request_repaint();
                break;
            }
            Err(err) => {
                let _ = tx.send(Event::Log(format!("[drpc] {err}")));
                let _ = tx.send(Event::DrpcActive(false));
                ctx.request_repaint();
                waiting_logged = true;
                if !sleep_interruptible(&stop, Duration::from_secs(10)) {
                    break;
                }
            }
        }
    }
    let _ = tx.send(Event::DrpcActive(false));
    ctx.request_repaint();
}

#[cfg(unix)]
fn runtime_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }))
}

#[cfg(unix)]
fn connect_socket() -> Option<(PathBuf, IpcStream)> {
    let runtime = runtime_dir();
    let mut candidates = Vec::new();
    for index in 0..10 {
        candidates.push(runtime.join(format!("discord-ipc-{index}")));
        candidates.push(
            runtime
                .join("app")
                .join("com.discordapp.Discord")
                .join(format!("discord-ipc-{index}")),
        );
        candidates.push(
            runtime
                .join("app")
                .join("com.discordapp.DiscordCanary")
                .join(format!("discord-ipc-{index}")),
        );
    }
    for path in candidates {
        if path.exists() {
            if let Ok(stream) = open_ipc(&path) {
                return Some((path, stream));
            }
        }
    }
    None
}

#[cfg(windows)]
fn connect_socket() -> Option<(PathBuf, IpcStream)> {
    for index in 0..10 {
        let pipe = PathBuf::from(format!(r"\\.\pipe\discord-ipc-{index}"));
        if let Ok(stream) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pipe)
        {
            return Some((pipe, stream));
        }
    }
    None
}

fn send_frame<S: Write>(stream: &mut S, opcode: u32, payload: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(payload).map_err(|err| format!("serialize IPC frame: {err}"))?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    stream
        .write_all(&frame)
        .map_err(|err| format!("write IPC frame: {err}"))
}

fn recv_frame<S: Read>(stream: &mut S) -> Result<Value, String> {
    let mut header = [0u8; 8];
    stream
        .read_exact(&mut header)
        .map_err(|err| format!("read IPC header: {err}"))?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if length > 1_048_576 {
        return Err(format!("Discord sent an oversized frame ({length} bytes)"));
    }
    let mut body = vec![0u8; length];
    stream
        .read_exact(&mut body)
        .map_err(|err| format!("read IPC body: {err}"))?;
    let value: Value =
        serde_json::from_slice(&body).map_err(|err| format!("parse IPC frame: {err}"))?;
    let _ = opcode;
    Ok(value)
}

#[cfg(unix)]
type IpcStream = UnixStream;
#[cfg(windows)]
type IpcStream = std::fs::File;

#[cfg(unix)]
fn open_ipc(socket: &PathBuf) -> Result<IpcStream, String> {
    let stream = UnixStream::connect(socket)
        .map_err(|err| format!("connect {}: {err}", socket.display()))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|err| format!("set IPC timeout: {err}"))?;
    Ok(stream)
}

#[cfg(all(unix, test))]
pub(crate) fn connect_and_set(
    socket: &PathBuf,
    client_id: &str,
    details: &str,
    state_text: &str,
    activity_pid: u32,
) -> Result<IpcStream, String> {
    let stream = open_ipc(socket)?;
    handshake_and_set(stream, client_id, details, state_text, activity_pid)
}

fn handshake_and_set(
    mut stream: IpcStream,
    client_id: &str,
    details: &str,
    state_text: &str,
    activity_pid: u32,
) -> Result<IpcStream, String> {

    send_frame(
        &mut stream,
        OP_HANDSHAKE,
        &json!({"v": 1, "client_id": client_id}),
    )?;
    let response = recv_frame(&mut stream)?;
    if let Some(message) = response.get("message").and_then(|value| value.as_str()) {
        return Err(format!("Discord handshake failed: {message}"));
    }

    let mut activity = json!({
        "timestamps": {"start": util::now_epoch()},
    });
    if !details.trim().is_empty() {
        activity["details"] = Value::String(details.to_string());
    }
    if !state_text.trim().is_empty() {
        activity["state"] = Value::String(state_text.to_string());
    }
    let nonce = format!("{}-{}", activity_pid, util::now_nanos());
    send_frame(
        &mut stream,
        OP_FRAME,
        &json!({
            "cmd": "SET_ACTIVITY",
            "args": {"pid": activity_pid, "activity": activity},
            "nonce": nonce,
        }),
    )?;
    let response = recv_frame(&mut stream)?;
    if response.get("evt").and_then(|value| value.as_str()) == Some("ERROR") {
        let detail = response
            .get("data")
            .map(|value| value.to_string())
            .unwrap_or_default();
        return Err(format!("Discord rejected the activity: {detail}"));
    }
    Ok(stream)
}

pub(crate) fn clear_and_close(stream: &mut IpcStream, activity_pid: u32) {
    let nonce = format!("clear-{}-{}", activity_pid, util::now_nanos());
    let _ = send_frame(
        stream,
        OP_FRAME,
        &json!({
            "cmd": "SET_ACTIVITY",
            "args": {"pid": activity_pid, "activity": null},
            "nonce": nonce,
        }),
    );
    let _ = send_frame(stream, OP_CLOSE, &json!({}));
}
