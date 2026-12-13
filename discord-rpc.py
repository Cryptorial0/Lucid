#!/usr/bin/env python3
"""Minimal zero-dependency Discord Rich Presence client over Unix IPC."""

import argparse
import json
import os
import signal
import socket
import struct
import sys
import time
import uuid
from pathlib import Path


def find_ipc_socket() -> str:
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    candidates = [
        Path(runtime_dir) / f"discord-ipc-{i}" for i in range(10)
    ] + [
        Path(runtime_dir) / "app" / "com.discordapp.Discord" / f"discord-ipc-{i}"
        for i in range(10)
    ]
    for path in candidates:
        if path.exists():
            return str(path)
    raise FileNotFoundError("No discord-ipc-* socket found. Is Discord running?")


def send_frame(sock: socket.socket, op: int, payload: dict) -> None:
    data = json.dumps(payload).encode("utf-8")
    sock.sendall(struct.pack("<II", op, len(data)) + data)


def recv_frame(sock: socket.socket) -> tuple[int, dict]:
    header = sock.recv(8)
    if len(header) < 8:
        raise ConnectionError("Discord IPC closed")
    op, length = struct.unpack("<II", header)
    body = b""
    while len(body) < length:
        chunk = sock.recv(length - len(body))
        if not chunk:
            raise ConnectionError("Discord IPC closed mid-frame")
        body += chunk
    return op, json.loads(body.decode("utf-8"))


def main() -> int:
    parser = argparse.ArgumentParser(description="Fake Discord Rich Presence")
    parser.add_argument("--client-id", default="1445160676522856458", help="Discord Application ID")
    parser.add_argument("--details", default="", help="Top line (optional)")
    parser.add_argument("--state", default="", help="Second line (optional)")
    parser.add_argument("--large-image", default="", help="Asset key uploaded in Discord Dev Portal")
    parser.add_argument("--large-text", default="Grand Theft Auto VI", help="Hover text for large image")
    args = parser.parse_args()

    sock_path = find_ipc_socket()
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(sock_path)

    running = True

    def stop(_sig, _frame) -> None:
        nonlocal running
        running = False

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)

    send_frame(sock, 0, {"v": 1, "client_id": args.client_id})
    _op, _resp = recv_frame(sock)

    activity: dict = {
        "timestamps": {"start": int(time.time())},
    }
    if args.details:
        activity["details"] = args.details
    if args.state:
        activity["state"] = args.state
    if args.large_image:
        activity["assets"] = {
            "large_image": args.large_image,
            "large_text": args.large_text,
        }

    send_frame(
        sock,
        1,
        {
            "cmd": "SET_ACTIVITY",
            "args": {"pid": os.getpid(), "activity": activity},
            "nonce": str(uuid.uuid4()),
        },
    )
    _op, resp = recv_frame(sock)
    if resp.get("evt") == "ERROR":
        print("Discord error:", resp.get("data"), file=sys.stderr)
        return 1

    print(f"Rich Presence active on {sock_path}. Press Ctrl+C to stop.")
    while running:
        time.sleep(1)

    sock.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
