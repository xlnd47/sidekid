"""Draws the app icon, a controller on dark green. `icon.py x.png` gives 512 pixels (or `icon.py x.png 64`), `icon.py x.ico` all sizes of Windows,
`icon.py x.png 1024 full` the one for a phone."""
import math, struct, sys, zlib


def cover(d):
    return max(0.0, min(1.0, 0.5 - d))


def rrect(x, y, cx, cy, w, h, r):
    qx, qy = abs(x - cx) - w + r, abs(y - cy) - h + r
    return math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - r


def mix(a, b, t):
    return [p + (q - p) * t for p, q in zip(a, b)]


def png(n, full=False):
    """Everything is drawn for 512 points; `s` is how many of those one pixel is. `full` has no round corners and nothing
    see-through, because iOS cuts the icon itself."""
    s = 512 / n
    rows = bytearray()
    for j in range(n):
        rows.append(0)
        for i in range(n):
            x, y = (i + 0.5) * s, (j + 0.5) * s
            if full:
                x, y = 256 + (x - 256) * 0.82, 260 + (y - 256) * 0.82
            c = mix([15, 27, 30], [255, 203, 71], cover(rrect(x, y, 256, 262, 158, 100, 92) / s))
            pad = min(rrect(x, y, 186, 262, 44, 14, 6), rrect(x, y, 186, 262, 14, 44, 6))
            dots = min(math.hypot(x - 304, y - 286), math.hypot(x - 350, y - 240)) - 21
            c = mix(c, [15, 27, 30], cover(min(pad, dots) / s))
            a = cover(rrect(x, y, 256, 256, 206, 206, 92) / s)
            rows += bytes(round(v) for v in c) + (b"" if full else bytes([round(a * 255)]))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    head = struct.pack(">IIBBBBB", n, n, 8, 2 if full else 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")


def ico(sizes):
    images = [png(n) for n in sizes]
    out, at = struct.pack("<HHH", 0, 1, len(sizes)), 6 + 16 * len(sizes)
    for n, image in zip(sizes, images):
        out += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(image), at)
        at += len(image)
    return out + b"".join(images)


target, size = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 512
open(target, "wb").write(ico([256, 64, 48, 32, 24, 16]) if target.endswith(".ico") else png(size, "full" in sys.argv))
