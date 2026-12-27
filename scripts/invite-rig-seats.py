#!/usr/bin/env python3
"""The seat supervisor in case 10 of scripts/invite-rig.sh: a box whose one seat is its owner's.

The real daemon, `punktfunk-seats`, needs systemd, logind and accounts, which the rig's container
lacks. This one does the part of it that a door needs to send a device to a seat:

- starts the owner's host with the environment that `render_env` in
  crates/host/pf-seats/src/linux/session.rs gives it, on the ports of the first seat;
- every two seconds, the daemon's own pace, copies the box's pairing list and profiles for the
  seat's host to read, and the owner's display settings for the door;
- answers `list` on the daemon's socket (crates/host/pf-seats/src/ipc.rs), and every other command
  with an error.

The socket appears once the seat's host answers. SIGTERM ends both. Run as root.
"""

import hashlib
import json
import os
import shutil
import signal
import socket
import socketserver
import ssl
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

SEAT = "5ea7" * 8
NATIVE_PORT, MGMT_PORT = 9779, 47995
TOKEN = "seat-rig"
SOCKET = Path("/run/punktfunk/seats.sock")
BOX = Path("/var/lib/punktfunk")
STATE = Path("/var/lib/punktfunk-seats")
LIBRARY = STATE / "library"
TRUST = STATE / "trust" / SEAT
HOME = Path("/tmp/owner")
CONFIG = HOME / ".config/punktfunk"


def start_host():
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(HOME),
        "NO_COLOR": "1",
        "RUST_LOG": "info,punktfunk_host::invites=debug",
        "PUNKTFUNK_SEAT_SESSION": "1",
        "PUNKTFUNK_SEAT_ID": SEAT,
        "PUNKTFUNK_SEAT_OWNER": "1",
        "PUNKTFUNK_TRUST_DIR": str(TRUST),
        "PUNKTFUNK_PAIRING": "refused",
        "PUNKTFUNK_NATIVE_PORT": str(NATIVE_PORT),
        "PUNKTFUNK_MGMT_BIND": f"127.0.0.1:{MGMT_PORT}",
        "PUNKTFUNK_MDNS": "0",
        "PUNKTFUNK_WEBTRANSPORT": "0",
        "PUNKTFUNK_MGMT_TOKEN": TOKEN,
        # What the row's runner, packaging/linux/seat-session, adds on a box without KWin.
        "PUNKTFUNK_SEAT_HEADLESS": "1",
        "PUNKTFUNK_COMPOSITOR": "gamescope",
    }
    return subprocess.Popen(["punktfunk-host", "serve"], env=env)


def answers():
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", MGMT_PORT)) == 0


def copy(name, source, target):
    """Brings `target/name` level with `source/name`. The copy keeps the time of its source."""
    new, old = source / name, target / name
    if not new.exists():
        old.unlink(missing_ok=True)
    elif not old.exists() or new.stat().st_mtime_ns != old.stat().st_mtime_ns:
        shutil.copy2(new, target / f"{name}.tmp")
        os.replace(target / f"{name}.tmp", old)


def keep_copying():
    while True:
        copy("display-settings.json", CONFIG, LIBRARY)
        copy("display-settings.json", LIBRARY, TRUST)
        for name in ("punktfunk1-paired.json", "profiles.json", "seat-defaults.json"):
            copy(name, BOX, TRUST)
        time.sleep(2)


def pin(certificate):
    der = ssl.PEM_cert_to_DER_cert((CONFIG / certificate).read_text())
    return hashlib.sha256(der).hexdigest()


def row():
    return {
        "id": SEAT,
        "name": "Owner",
        "account": "owner",
        "display_slot": 12,
        "native_port": NATIVE_PORT,
        "mgmt_port": MGMT_PORT,
        "runtime": {"state": "running"},
        "owner": True,
        "fingerprint": pin("native-cert.pem"),
        "pq_fingerprint": pin("native-mldsa87-cert.pem"),
    }


class Request(socketserver.StreamRequestHandler):
    """One connection, one request: a four-byte big-endian length, then JSON, both ways."""

    def handle(self):
        (length,) = struct.unpack(">I", self.rfile.read(4))
        command = json.loads(self.rfile.read(length))["command"]["type"]
        if command == "list":
            answer = {"status": "success", "result": {"kind": "list", "seats": [row()]}}
        else:
            print(f"[seats] refused {command}", flush=True)
            error = {"code": "backend", "message": f"the rig answers no {command}"}
            answer = {"status": "error", "error": error}
        body = json.dumps({"schema_version": 1, **answer}).encode()
        self.wfile.write(struct.pack(">I", len(body)) + body)


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    token = STATE / "seats/hosts" / SEAT / "mgmt-token"
    for folder in (BOX, LIBRARY, TRUST, token.parent, SOCKET.parent):
        folder.mkdir(parents=True, exist_ok=True)
    token.write_text(f"PUNKTFUNK_MGMT_TOKEN={TOKEN}\n")
    SOCKET.unlink(missing_ok=True)
    host = start_host()
    try:
        while not answers():
            if host.poll() is not None:
                sys.exit("the seat's host ended")
            time.sleep(0.2)
        threading.Thread(target=keep_copying, daemon=True).start()
        with socketserver.ThreadingUnixStreamServer(str(SOCKET), Request) as server:
            server.daemon_threads = True
            server.serve_forever()
    finally:
        host.terminate()
        host.wait()
        SOCKET.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
