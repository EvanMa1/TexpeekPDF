#!/usr/bin/env python3
# Copyright (C) 2026 EvanMa1 and texpeek contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Draws texpeek's icon, that of docs/media/logo.svg, in the sizes Windows asks for.

    python scripts/icon.py

It writes assets/texpeek.ico and assets/texpeek.png, with nothing but Python.
In the small sizes the edges are put on whole pixels, and what would be a blur
is left out.
"""

import struct
import zlib
from pathlib import Path

SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
# Points taken in each pixel, in both directions.
FINE = 8


def rgb(text):
    return tuple(int(text[i:i + 2], 16) for i in (0, 2, 4))


BLUE, DARK_BLUE = rgb("3f7bf0"), rgb("1e47ad")
WHITE, FOLD, GRAY = rgb("ffffff"), rgb("b9caf3"), rgb("c3ccdc")
YELLOW, LINE = rgb("ffe27a"), rgb("2459c9")


def rounded(x0, y0, x1, y1, r):
    """Whether a point is in a rectangle with round corners."""
    def inside(x, y):
        if not (x0 <= x <= x1 and y0 <= y <= y1):
            return False
        dx = max(x0 + r - x, x - (x1 - r), 0)
        dy = max(y0 + r - y, y - (y1 - r), 0)
        return dx * dx + dy * dy <= r * r
    return inside


def shapes(size):
    """What is drawn, from the back to the front: a shape and its color."""
    k = size / 64
    snap = size <= 48

    def at(v):
        return round(v * k) if snap else v * k

    def bar(x0, y0, x1, y1, r):
        top, high = at(y0), max(at(y1 - y0), 1)
        return rounded(at(x0), top, at(x1), top + high, 0 if size < 32 else r * k)

    # The sheet fills more of a small icon.
    left, top, right, bottom = (14, 9, 50, 55) if size < 32 else (14, 11, 48, 54)
    x0, y0, x1, y1 = at(left), at(top), at(right), at(bottom)
    cut = at(10) if size >= 32 else at(12)
    sheet = rounded(x0, y0, x1, y1, 4 * k)

    def page(x, y):
        return sheet(x, y) and (x - (x1 - cut)) - (y - y0) <= 0

    def fold(x, y):
        return x1 - cut <= x <= x1 and y0 <= y <= y0 + cut and page(x, y)

    def ground(x, y):
        t = (x + y) / (2 * size)
        return tuple(a + (b - a) * t for a, b in zip(BLUE, DARK_BLUE))

    out = [(rounded(0, 0, size, size, 15 * k), ground), (page, WHITE), (fold, FOLD)]
    if size < 32:
        # A line of text, the one that is marked, and another line.
        pad = max(at(5), 1)
        for y, high, color in [(23, 3, GRAY), (32, 9, YELLOW), (46, 3, GRAY)]:
            y0_, h = at(y), max(at(high), 1)
            x1_ = x1 - pad if color == YELLOW or y > 40 else x1 - cut
            out.append((rounded(x0 + pad, y0_, max(x1_, x0 + pad + 2), y0_ + h, 0), color))
        if size >= 24:
            y = at(32) + max(at(9), 1) // 2
            out.append((rounded(x0 + pad + 1, y, x1 - pad - 1, y + 1, 0), LINE))
        return out
    out += [
        (bar(20, 25, 35, 28, 1.5), GRAY),
        (bar(18, 32, 44, 40, 2), YELLOW),
        (bar(21, 34.5, 41, 37.5, 1.5), LINE),
        (bar(20, 44, 42, 47, 1.5), GRAY),
    ]
    return out


def draw(size):
    """The icon as rows of RGBA bytes."""
    layers = shapes(size)
    rows = []
    for py in range(size):
        row = bytearray()
        for px in range(size):
            r = g = b = n = 0
            for sy in range(FINE):
                y = py + (sy + 0.5) / FINE
                for sx in range(FINE):
                    x = px + (sx + 0.5) / FINE
                    color = None
                    for inside, c in layers:
                        if inside(x, y):
                            color = c
                    if color is None:
                        continue
                    if callable(color):
                        color = color(x, y)
                    r, g, b, n = r + color[0], g + color[1], b + color[2], n + 1
            d = max(n, 1)
            row += bytes((round(r / d), round(g / d), round(b / d), round(255 * n / FINE**2)))
        rows.append(bytes(row))
    return rows


def png(size, rows):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    data = zlib.compress(b"".join(b"\0" + r for r in rows), 9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", data) + chunk(b"IEND", b"")


def bitmap(size, rows):
    """As Windows has always had them: from the bottom up, BGRA, then a mask."""
    head = struct.pack("<IiiHHIIiiII", 40, size, 2 * size, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = b"".join(
        bytes(v for x in range(0, 4 * size, 4) for v in (r[x + 2], r[x + 1], r[x], r[x + 3]))
        for r in reversed(rows)
    )
    mask = b""
    for r in reversed(rows):
        bits = bytearray((size + 31) // 32 * 4)
        for x in range(size):
            if r[4 * x + 3] == 0:
                bits[x // 8] |= 0x80 >> (x % 8)
        mask += bytes(bits)
    return head + pixels + mask


def main():
    folder = Path(__file__).resolve().parent.parent / "assets"
    folder.mkdir(exist_ok=True)
    images = []
    for size in SIZES:
        rows = draw(size)
        images.append((size, png(size, rows) if size > 64 else bitmap(size, rows)))
        if size == 256:
            (folder / "texpeek.png").write_bytes(images[-1][1])
    ico = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for size, data in images:
        ico += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    (folder / "texpeek.ico").write_bytes(ico + b"".join(data for _, data in images))


if __name__ == "__main__":
    main()
