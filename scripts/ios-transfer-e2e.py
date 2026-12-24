#!/usr/bin/env python3
"""Files and links from the iPhone simulator with two desktops, end to end.

Runs two `desktop` examples on fresh state dirs, then
app/integration_test/ios_transfer_test.dart on the simulator. When the app
prints TAWAM_E2E_READY, puts items in the share queue as the share extension
would (a file for the second desktop, a link for the first, a text, and a
file for a desktop that isn't paired), brings the app back to the front, and
sends a file from the first desktop. Then checks that each went only where
it was meant to.

    scripts/ios-transfer-e2e.py --sim SIMULATOR_ID
"""

import argparse
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GROUP = "group.app.tawam.mobile"
NOBODY = "f" * 64


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.bind(("0.0.0.0", 0))
        return s.getsockname()[1]


class Desktop:
    def __init__(self, name, state):
        self.name = name
        self.state = state / name
        self.port = free_port()
        self.lines = []
        self.code = None
        self.ready = threading.Event()
        self.process = subprocess.Popen(
            [
                str(ROOT / "target/debug/examples/desktop"),
                "--state", str(self.state), "--port", str(self.port),
                "--code", "--auto-confirm",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
        )
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.lines.append(line.rstrip())
            print(f"[{self.name}] {line.rstrip()}")
            found = re.match(r"pairing code: (\d+)", line)
            if found:
                self.code = found.group(1)
                self.ready.set()

    def type(self, line):
        print(f"[driver] {self.name} > {line}")
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()

    def count(self, start):
        return sum(line.startswith(start) for line in self.lines)

    def received(self):
        return sorted(p.name for p in (self.state / "incoming").rglob("*") if p.is_file())


def queue(group, order, kind, name, data, desktop=None):
    """As ShareQueue.swift lays an item out: whole, then renamed into place."""
    item_id = f"{int(time.time() * 1000):014d}-e2e-{order}"
    staging = group / "staging" / item_id
    staging.mkdir(parents=True)
    (staging / "payload").write_bytes(data)
    meta = {"id": item_id, "kind": kind, "name": name, "size": len(data)}
    if desktop:
        meta["desktop"] = desktop
    (staging / "meta.json").write_text(json.dumps(meta))
    (group / "queue").mkdir(exist_ok=True)
    os.rename(staging, group / "queue" / item_id)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--sim", required=True)
    parser.add_argument("--app-id", default="app.tawam.mobile")
    args = parser.parse_args()

    state = Path(tempfile.mkdtemp(prefix="tawam-transfer-e2e-"))
    print(f"state: {state}")
    subprocess.run(
        ["cargo", "build", "-q", "-p", "tawam-core", "--example", "desktop"],
        cwd=ROOT,
        check=True,
    )
    a, b = Desktop("a", state), Desktop("b", state)
    for desktop in (a, b):
        if not desktop.ready.wait(30):
            sys.exit(f"desktop {desktop.name} printed no pairing code")

    def simctl(*command):
        return subprocess.run(
            ["xcrun", "simctl", *command], capture_output=True, text=True, check=True
        ).stdout.strip()

    listed = []
    left = []

    def drive():
        group = Path(simctl("get_app_container", args.sim, args.app_id, GROUP))
        desktops = json.loads((group / "desktops.json").read_text())
        listed.extend(desktops)
        first, second = desktops[0]["id"], desktops[1]["id"]
        # Whatever an earlier run left.
        for old in (group / "queue").glob("*"):
            subprocess.run(["rm", "-rf", str(old)], check=True)
        simctl("launch", args.sim, "com.apple.Preferences")
        time.sleep(3)
        queue(group, 1, "file", "to-b.txt", b"for the second desktop", second)
        queue(group, 2, "link", "link", b"https://example.com/shared", first)
        queue(group, 3, "text", "text", b"for every clipboard")
        queue(group, 4, "file", "to-nobody.txt", b"its desktop is gone", NOBODY)
        simctl("launch", args.sim, args.app_id)
        time.sleep(3)
        source = state / f"from-a-{int(time.time())}.txt"
        source.write_text("from the first desktop")
        a.type(f"send {source}")
        time.sleep(4)
        simctl("io", args.sim, "screenshot", str(state / "not-sent.png"))
        for item in (group / "queue").glob("*"):
            left.append(json.loads((item / "meta.json").read_text())["name"])

    flutter = subprocess.Popen(
        [
            "flutter", "test", "integration_test/ios_transfer_test.dart",
            "-d", args.sim,
            f"--dart-define=TAWAM_CODES={a.code},{b.code}",
            f"--dart-define=TAWAM_PORTS={a.port},{b.port}",
        ],
        cwd=ROOT / "app",
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    driver = None
    for line in flutter.stdout:
        print(f"[app] {line.rstrip()}")
        if "TAWAM_E2E_READY" in line:
            driver = threading.Thread(target=drive)
            driver.start()
    result = flutter.wait()
    if driver:
        driver.join()
    for desktop in (a, b):
        desktop.process.kill()

    checks = {
        "the app's test passed": result == 0,
        "the extension's list names both": len(listed) == 2
        and all(set(d) == {"id", "name"} for d in listed),
        "only A got the link shared for it": a.count("link received") == 1,
        "only B got the link sent to it": b.count("link received") == 1,
        "only B got the file": b.received() == ["to-b.txt"] and a.received() == [],
        "both got the shared text": a.count("clipboard text") == 1
        and b.count("clipboard text") == 1,
        # Kept until the user has been told, which a script can't tap.
        "only the file for no desktop is left": left == ["to-nobody.txt"],
    }
    for check, passed in checks.items():
        print(f"{'ok  ' if passed else 'FAIL'} {check}")
    print(f"screenshot and state in {state}")
    sys.exit(0 if all(checks.values()) else 1)


if __name__ == "__main__":
    main()
