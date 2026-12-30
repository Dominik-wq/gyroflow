#!/usr/bin/env python3
"""Generate placeholder tile/splash PNGs for the Gyroflow Xbox UWP package.

Usage: python3 xbox/tools/make_assets.py
No third-party modules are required.
"""
import math
import os
import struct
import sys
import zlib

OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "shell", "Assets")

SIZES = {
    "StoreLogo.png": (50, 50),
    "Square44x44Logo.png": (44, 44),
    "Square150x150Logo.png": (150, 150),
    "Wide310x150Logo.png": (310, 150),
    "SplashScreen.png": (620, 300),
}

BG = (16, 20, 24, 255)
TEAL = (60, 210, 190, 255)
ORANGE = (255, 140, 60, 255)
LIGHT = (235, 240, 244, 255)


def write_png(path, width, height, pixels):
    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data +
                struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF))

    raw = bytearray()
    for y in range(height):
        raw.append(0)
        row = pixels[y * width * 4:(y + 1) * width * 4]
        raw.extend(row)
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    png += chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(png)


def set_px(pixels, width, height, x, y, color):
    if 0 <= x < width and 0 <= y < height:
        i = (int(y) * width + int(x)) * 4
        pixels[i:i + 4] = bytes(color)


def render(width, height):
    pixels = bytearray(bytes(BG) * (width * height))
    # Subtle vertical gradient background.
    for y in range(height):
        t = y / max(1, height - 1)
        shade = int(16 + 14 * t)
        for x in range(width):
            i = (y * width + x) * 4
            pixels[i:i + 4] = bytes((shade, shade + 4, shade + 8, 255))

    cx = width / 2.0
    cy = height / 2.0
    r = min(width, height) * 0.30
    thickness = max(2.0, r * 0.14)
    # Gyroscope ring.
    for y in range(height):
        for x in range(width):
            dx = x + 0.5 - cx
            dy = y + 0.5 - cy
            d = math.hypot(dx, dy)
            if abs(d - r) <= thickness:
                blend = max(0.0, min(1.0, (thickness - abs(d - r)) / thickness + 0.35))
                i = (y * width + x) * 4
                for c in range(3):
                    pixels[i + c] = int(pixels[i + c] * (1 - blend) + TEAL[c] * blend)
            # Inner horizon bar.
            if abs(dy) <= max(1.0, thickness * 0.45) and abs(dx) <= r * 0.72:
                i = (y * width + x) * 4
                for c in range(3):
                    pixels[i + c] = int(pixels[i + c] * 0.25 + LIGHT[c] * 0.75)
            # Small orange accent dot.
            if math.hypot(dx - r * 0.62, dy + r * 0.62) <= max(1.5, r * 0.11):
                i = (y * width + x) * 4
                for c in range(3):
                    pixels[i + c] = ORANGE[c]
    return pixels


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    for name, (w, h) in SIZES.items():
        pixels = render(w, h)
        path = os.path.join(OUT_DIR, name)
        write_png(path, w, h, pixels)
        print("wrote", os.path.relpath(path))
    return 0


if __name__ == "__main__":
    sys.exit(main())
