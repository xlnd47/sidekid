"""Draws call.ico: a white telephone handset on green, in all sizes Windows uses."""
import math, pathlib, struct, zlib
GREEN, WHITE = (28, 158, 88), (255, 255, 255)
def cover(d): return max(0.0, min(1.0, 0.5 - d))
def rrect(x, y, cx, cy, w, h, r):
    qx, qy = abs(x - cx) - w + r, abs(y - cy) - h + r
    return math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - r
def handset(x, y):
    # In a 256 square: the handset tilted, with an arc between earpiece and mouthpiece.
    dx, dy = x - 128, y - 128
    a = math.radians(-45)
    u, v = dx * math.cos(a) - dy * math.sin(a), dx * math.sin(a) + dy * math.cos(a)
    v += 26
    cx, cy, r = 0, 112, 124
    ang = math.atan2(u - cx, cy - v)
    lim = 0.56
    ring = abs(math.hypot(u - cx, v - cy) - r) - 17 if abs(ang) < lim else 1e9
    ends = min(rrect(u, v, s * 66, 22, 24, 31, 13) for s in (-1, 1))
    return min(ring, ends)
def png(n):
    k, ss, rows = 256 / n, (1 if n >= 128 else 4), bytearray()
    for j in range(n):
        rows.append(0)
        for i in range(n):
            back = hand = 0.0
            for q in range(ss * ss):
                x, y = (i + (q % ss + 0.5) / ss) * k, (j + (q // ss + 0.5) / ss) * k
                e = k / ss
                back += cover(rrect(x, y, 128, 128, 120, 120, 56) / e)
                hand += cover(handset(x, y) / e)
            back, hand = back / ss**2, hand / ss**2
            rows += bytes([*(round(g + (w - g) * hand) for g, w in zip(GREEN, WHITE)), round(back * 255)])
    def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")
sizes = [256, 128, 96, 64, 48, 32, 24, 16]
images = [png(n) for n in sizes]
out, at = struct.pack("<HHH", 0, 1, len(sizes)), 6 + 16 * len(sizes)
for n, d in zip(sizes, images):
    out += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(d), at); at += len(d)
here = pathlib.Path(__file__).parent
(here / "call.ico").write_bytes(out + b"".join(images))
