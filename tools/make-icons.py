"""Draws res/phone.ico and res/add.ico (16, 32, 48 px, 32-bit) with the standard library only."""
import struct

SS = 4  # supersampling for smooth edges


def rrect(x, y, x0, y0, x1, y1, r):
    """True if (x, y) is inside the rounded rectangle; coordinates are 0..1."""
    if not (x0 <= x <= x1 and y0 <= y <= y1):
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def phone(x, y):
    if rrect(x, y, 0.38, 0.79, 0.62, 0.86, 0.035):
        return (240, 240, 240, 255)  # home bar
    if rrect(x, y, 0.27, 0.13, 0.73, 0.74, 0.04):
        return (74, 158, 255, 255)  # screen
    if rrect(x, y, 0.20, 0.04, 0.80, 0.96, 0.12):
        return (45, 52, 64, 255)  # body
    return None


def add(x, y):
    if (abs(x - 0.5) <= 0.07 and abs(y - 0.5) <= 0.27) or (abs(y - 0.5) <= 0.07 and abs(x - 0.5) <= 0.27):
        return (255, 255, 255, 255)
    if (x - 0.5) ** 2 + (y - 0.5) ** 2 <= 0.46 ** 2:
        return (46, 160, 67, 255)
    return None


def image(shape, n):
    rows = []
    for py in range(n):
        row = []
        for px in range(n):
            acc = [0, 0, 0, 0]
            for sy in range(SS):
                for sx in range(SS):
                    c = shape((px + (sx + 0.5) / SS) / n, (py + (sy + 0.5) / SS) / n)
                    if c:
                        for i in range(3):
                            acc[i] += c[i] * c[3]
                        acc[3] += c[3]
            a = acc[3] / (SS * SS)
            rgb = [round(acc[i] / acc[3]) if acc[3] else 0 for i in range(3)]
            row.append((*rgb, round(a)))
        rows.append(row)
    return rows


def dib(rows):
    n = len(rows)
    head = struct.pack('<IiiHHIIiiII', 40, n, 2 * n, 1, 32, 0, 0, 0, 0, 0, 0)
    pix = b''.join(bytes((b, g, r, a)) for row in reversed(rows) for (r, g, b, a) in row)
    mask_row = ((n + 31) // 32) * 4
    mask = bytes(mask_row * n)  # alpha does the work; the AND mask stays clear
    return head + pix + mask


def ico(path, shape):
    imgs = [dib(image(shape, n)) for n in (16, 32, 48)]
    out = struct.pack('<HHH', 0, 1, len(imgs))
    off = 6 + 16 * len(imgs)
    for n, d in zip((16, 32, 48), imgs):
        out += struct.pack('<BBBBHHII', n, n, 0, 0, 1, 32, len(d), off)
        off += len(d)
    with open(path, 'wb') as f:
        f.write(out + b''.join(imgs))


if __name__ == '__main__':
    ico('res/phone.ico', phone)
    ico('res/add.ico', add)
