#!/usr/bin/env python3
"""The iPhone simulator as the desktop's webcam, end to end.

Runs the `desktop` example on a fresh state dir, then
app/integration_test/ios_camera_test.dart on the simulator, typing the
desktop's side at each step the app prints. Afterwards each saved stream
(STATE/camera-N.h264) is decoded with ffmpeg, its first and last frames
saved as PNG next to it.

    scripts/ios-camera-e2e.py --sim SIMULATOR_ID [--port 47931]
"""

import argparse
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--sim", required=True)
    parser.add_argument("--port", type=int, default=47931)
    parser.add_argument("--app-id", default="app.tawam.mobile")
    args = parser.parse_args()

    state = Path(tempfile.mkdtemp(prefix="tawam-cam-e2e-"))
    print(f"state: {state}")
    subprocess.run(
        ["cargo", "build", "-q", "-p", "tawam-core", "--example", "desktop"],
        cwd=ROOT,
        check=True,
    )
    desktop = subprocess.Popen(
        [
            str(ROOT / "target/debug/examples/desktop"),
            "--state", str(state), "--port", str(args.port),
            "--code", "--auto-confirm",
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    desktop_log = open(state / "desktop.log", "w")
    code = []
    got_code = threading.Event()

    def read_desktop():
        for line in desktop.stdout:
            desktop_log.write(line)
            desktop_log.flush()
            print(f"[desktop] {line.rstrip()}")
            found = re.match(r"pairing code: (\d+)", line)
            if found:
                code.append(found.group(1))
                got_code.set()

    threading.Thread(target=read_desktop, daemon=True).start()
    if not got_code.wait(30):
        sys.exit("the desktop printed no pairing code")

    def type_(line, wait=0.0):
        time.sleep(wait)
        print(f"[driver] > {line}")
        desktop.stdin.write(line + "\n")
        desktop.stdin.flush()

    def leave_and_return():
        time.sleep(1)
        print("[driver] to the background")
        subprocess.run(["xcrun", "simctl", "launch", args.sim, "com.apple.Preferences"])
        time.sleep(4)
        print("[driver] back to the front")
        subprocess.run(["xcrun", "simctl", "launch", args.sim, args.app_id])

    def screenshot(name):
        subprocess.run(
            ["xcrun", "simctl", "io", args.sim, "screenshot", str(state / f"{name}.png")],
            capture_output=True,
        )

    steps = {
        "ready": lambda: type_("camera", 1),
        "yes": lambda: type_("camera back", 1),
        "running": lambda: (screenshot("phone-running"), type_("facing front")),
        "desktop-stop": lambda: (screenshot("phone-stopped"), type_("camera", 1)),
        "switched": lambda: (
            type_("key"),
            type_("camera front", 2),
            type_("stop", 3),
        ),
        "phone-stop": lambda: type_("camera", 1),
        "leave": leave_and_return,
        "away": lambda: type_("camera"),
        "back": lambda: type_("camera", 2),
        "kill": lambda: (time.sleep(1), desktop.kill(), print("[driver] desktop killed")),
    }

    flutter = subprocess.Popen(
        [
            "flutter", "test", "integration_test/ios_camera_test.dart",
            "-d", args.sim,
            f"--dart-define=TAWAM_CODE={code[0]}",
            "--dart-define=TAWAM_HOST=127.0.0.1",
            f"--dart-define=TAWAM_PORT={args.port}",
        ],
        cwd=ROOT / "app",
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    flutter_log = open(state / "flutter.log", "w")
    for line in flutter.stdout:
        flutter_log.write(line)
        flutter_log.flush()
        print(f"[app] {line.rstrip()}")
        found = re.search(r"TAWAM_CAM (\S+)", line)
        if found and found.group(1) in steps:
            threading.Thread(target=steps[found.group(1)], daemon=True).start()
    result = flutter.wait()
    if desktop.poll() is None:
        desktop.kill()
    time.sleep(1)

    for stream in sorted(state.glob("camera-*.h264")):
        probe = subprocess.run(
            [
                "ffprobe", "-v", "error", "-count_frames", "-select_streams", "v:0",
                "-show_entries", "stream=width,height,nb_read_frames",
                "-of", "csv=p=0", str(stream),
            ],
            capture_output=True,
            text=True,
        )
        print(f"{stream.name}: {stream.stat().st_size} bytes, "
              f"width,height,frames = {probe.stdout.strip()} {probe.stderr.strip()[:300]}")
        for which, keep in (("first", ["-frames:v", "1"]), ("last", ["-update", "1"])):
            subprocess.run(
                ["ffmpeg", "-v", "error", "-y", "-i", str(stream), *keep,
                 str(stream.with_suffix(f".{which}.png"))],
            )
    print(f"flutter test: exit {result}; logs and pictures in {state}")
    sys.exit(result)


if __name__ == "__main__":
    if not shutil.which("ffmpeg"):
        sys.exit("needs ffmpeg")
    main()
