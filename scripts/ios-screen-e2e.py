#!/usr/bin/env python3
"""The iPhone simulator's screen on the desktop, end to end.

Runs the `desktop` example on a fresh state dir, then
app/integration_test/ios_screen_test.dart on the simulator, typing the
desktop's side at each step the app prints. The simulator runs no
broadcast: a debug-only sender in the app sends a drawn screen through the
broadcast extension's code. Afterwards each saved stream (STATE/screen-N.h264)
is decoded with ffmpeg, a frame every second saved as PNG next to it, and
the sound (screen-N.aac) probed.

    scripts/ios-screen-e2e.py --sim SIMULATOR_ID [--port 47931]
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

    state = Path(tempfile.mkdtemp(prefix="tawam-screen-e2e-"))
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

    def screenshot(name):
        subprocess.run(
            ["xcrun", "simctl", "io", args.sim, "screenshot", str(state / f"{name}.png")],
            capture_output=True,
        )

    def leave_and_return():
        time.sleep(1)
        screenshot("phone-asking")
        print("[driver] to the background")
        subprocess.run(["xcrun", "simctl", "launch", args.sim, "com.apple.Preferences"])
        time.sleep(4)
        print("[driver] back to the front")
        subprocess.run(["xcrun", "simctl", "launch", args.sim, args.app_id])

    steps = {
        "off": lambda: type_("screen", 1),
        "ready": lambda: type_("screen", 1),
        "yes": lambda: type_("screen", 1),
        "running": lambda: (type_("key"), type_("stop", 2)),
        "desktop-stop": lambda: type_("screen", 1),
        "phone-stop": lambda: type_("screen", 1),
        "picker": lambda: (time.sleep(1), screenshot("phone-picker")),
        "ask": lambda: type_("screen", 1),
        "leave": leave_and_return,
        "away": lambda: type_("screen"),
        "again": lambda: type_("screen", 1),
        "kill": lambda: (time.sleep(1), desktop.kill(), print("[driver] desktop killed")),
    }

    flutter = subprocess.Popen(
        [
            "flutter", "test", "integration_test/ios_screen_test.dart",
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
        found = re.search(r"TAWAM_SCREEN (\S+)", line)
        if found and found.group(1) in steps:
            threading.Thread(target=steps[found.group(1)], daemon=True).start()
    result = flutter.wait()
    if desktop.poll() is None:
        desktop.kill()
    time.sleep(1)

    for stream in sorted(state.glob("screen-*.h264")):
        probe = subprocess.run(
            [
                "ffprobe", "-v", "error", "-select_streams", "v:0",
                "-show_entries", "frame=width,height", "-of", "csv=p=0", str(stream),
            ],
            capture_output=True,
            text=True,
        )
        sizes = {}
        for size in probe.stdout.split():
            sizes[size] = sizes.get(size, 0) + 1
        print(f"{stream.name}: {stream.stat().st_size} bytes, frames by size {sizes} "
              f"{probe.stderr.strip()[:300]}")
        # ffmpeg scales every frame to the first one's size, so each part
        # (a new SPS: the phone turned) is decoded on its own, its first and
        # last frames saved.
        for i, part in enumerate(split_at_sps(stream.read_bytes()), start=1):
            path = Path(str(stream.with_suffix("")) + f"-part{i}.h264")
            path.write_bytes(part)
            for which, keep in (("first", ["-frames:v", "1"]), ("last", ["-update", "1"])):
                subprocess.run(
                    ["ffmpeg", "-v", "error", "-y", "-i", str(path), *keep,
                     str(path.with_suffix(f".{which}.png"))],
                )
    for sound in sorted(state.glob("screen-*.aac")):
        probe = subprocess.run(
            [
                "ffprobe", "-v", "error", "-count_packets", "-show_entries",
                "stream=codec_name,sample_rate,channels,nb_read_packets",
                "-of", "csv=p=0", str(sound),
            ],
            capture_output=True,
            text=True,
        )
        fields = probe.stdout.strip().split(",")
        seconds = ""
        if len(fields) == 4 and fields[1].isdigit() and fields[3].isdigit():
            seconds = f", {int(fields[3]) * 1024 / int(fields[1]):.1f} s"
        print(f"{sound.name}: {sound.stat().st_size} bytes, codec,rate,channels,packets = "
              f"{probe.stdout.strip()}{seconds} {probe.stderr.strip()[:300]}")
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-i", str(sound), str(sound.with_suffix(".wav"))],
        )
    print(f"flutter test: exit {result}; logs and pictures in {state}")
    sys.exit(result)


def split_at_sps(stream):
    """An Annex B stream cut before each SPS (NAL type 7)."""
    starts = [
        m.start() for m in re.finditer(b"\x00\x00\x00\x01", stream)
        if m.end() < len(stream) and stream[m.end()] & 0x1F == 7
    ]
    if not starts or starts[0] != 0:
        starts.insert(0, 0)
    return [stream[a:b] for a, b in zip(starts, starts[1:] + [len(stream)])]


if __name__ == "__main__":
    if not shutil.which("ffmpeg"):
        sys.exit("needs ffmpeg")
    main()
