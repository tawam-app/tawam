#!/usr/bin/env python3
"""Makes app/ios/Runner/find_phone.wav: four loud chirps, then a short gap,
looped while the iPhone rings to be found."""

import array
import math
import pathlib
import wave

RATE = 22050
out = array.array("h")
for note in (2100, 2700, 2100, 2700):
    n = int(RATE * 0.14)
    for i in range(n):
        fade = min(1, i / 110, (n - i) / 110)  # 5 ms, so it doesn't click
        out.append(int(30000 * fade * math.sin(2 * math.pi * note * i / RATE)))
    out.extend([0] * int(RATE * 0.04))
out.extend([0] * int(RATE * 0.3))

path = pathlib.Path(__file__).parent.parent / "app/ios/Runner/find_phone.wav"
with wave.open(str(path), "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(RATE)
    w.writeframes(out.tobytes())
