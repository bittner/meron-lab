"""Pictures of the demo's people and senders, drawn here: the demo needs no
image files, and Meron can't look any up, as it has no internet.

Everyone pictured is made up.
"""

import struct
import zlib

SIZE = 192  # pixels, drawn twice as large and scaled down for smooth edges


def png(size, pixels):
    """A PNG of size x size RGB pixels."""
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

    rows = b''.join(b'\0' + bytes(pixels[y * size * 3:(y + 1) * size * 3]) for y in range(size))
    header = struct.pack('>IIBBBBB', size, size, 8, 2, 0, 0, 0)
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b'')


def rgb(value):
    value = value.lstrip('#')
    return tuple(int(value[i:i + 2], 16) for i in (0, 2, 4))


class Canvas:
    """Shapes in a unit square: (0, 0) top left, (1, 1) bottom right."""

    def __init__(self, background):
        self.n = SIZE * 2
        self.pixels = bytearray(rgb(background) * (self.n * self.n))

    def fill(self, box, inside, color):
        x0, y0, x1, y1 = (max(0, min(self.n, round(v * self.n))) for v in box)
        r, g, b = rgb(color)
        scale = 1 / self.n
        for py in range(y0, y1):
            y = (py + 0.5) * scale
            row = py * self.n
            for px in range(x0, x1):
                if inside((px + 0.5) * scale, y):
                    i = (row + px) * 3
                    self.pixels[i:i + 3] = bytes((r, g, b))

    def ellipse(self, cx, cy, rx, ry, color, where=lambda x, y: True):
        self.fill((cx - rx, cy - ry, cx + rx, cy + ry),
                  lambda x, y: ((x - cx) / rx) ** 2 + ((y - cy) / ry) ** 2 <= 1 and where(x, y), color)

    def ring(self, cx, cy, rx, ry, width, color, where=lambda x, y: True):
        def inside(x, y):
            outer = ((x - cx) / rx) ** 2 + ((y - cy) / ry) ** 2 <= 1
            inner = ((x - cx) / (rx - width)) ** 2 + ((y - cy) / (ry - width)) ** 2 <= 1
            return outer and not inner and where(x, y)
        self.fill((cx - rx, cy - ry, cx + rx, cy + ry), inside, color)

    def rect(self, x0, y0, x1, y1, color, radius=0.0):
        def inside(x, y):
            dx = max(x0 + radius - x, 0, x - (x1 - radius))
            dy = max(y0 + radius - y, 0, y - (y1 - radius))
            return dx * dx + dy * dy <= radius * radius
        self.fill((x0, y0, x1, y1), inside, color)

    def png(self):
        """Scaled down to SIZE, each pixel the average of four."""
        n, out = self.n, bytearray(SIZE * SIZE * 3)
        p = self.pixels
        for y in range(SIZE):
            top, bottom = 2 * y * n, (2 * y + 1) * n
            for x in range(SIZE):
                a, b = (top + 2 * x) * 3, (bottom + 2 * x) * 3
                for c in range(3):
                    out[(y * SIZE + x) * 3 + c] = (p[a + c] + p[a + 3 + c] + p[b + c] + p[b + 3 + c]) // 4
        return png(SIZE, out)


def portrait(background, skin, hair, shirt, style, glasses=False, beard=False):
    c = Canvas(background)
    shade = '#%02x%02x%02x' % tuple(round(v * 0.85) for v in rgb(skin))
    # Hair that falls behind the head and shoulders.
    if style == 'bob':
        c.ellipse(0.5, 0.45, 0.27, 0.28, hair, lambda x, y: y < 0.66)
    elif style == 'long':
        c.ellipse(0.5, 0.52, 0.27, 0.36, hair)
    elif style == 'bun':
        c.ellipse(0.5, 0.15, 0.1, 0.09, hair)
    elif style == 'curly':
        for cx, cy in ((0.3, 0.32), (0.38, 0.22), (0.5, 0.18), (0.62, 0.22), (0.7, 0.32), (0.28, 0.45),
                       (0.72, 0.45)):
            c.ellipse(cx, cy, 0.1, 0.1, hair)
    c.ellipse(0.5, 1.1, 0.44, 0.34, shirt)
    c.rect(0.43, 0.56, 0.57, 0.8, shade)
    c.ellipse(0.5, 0.45, 0.2, 0.24, skin)
    # Hair on top of the head.
    if style in ('bob', 'long', 'bun'):
        c.ellipse(0.5, 0.36, 0.215, 0.17, hair, lambda x, y: y < 0.33 + 0.08 * abs(x - 0.5) / 0.2)
    elif style == 'short':
        c.ellipse(0.5, 0.34, 0.215, 0.15, hair, lambda x, y: y < 0.33)
        c.ellipse(0.5, 0.4, 0.215, 0.2, hair, lambda x, y: y < 0.4 and abs(x - 0.5) > 0.17)
    if beard:
        c.ellipse(0.5, 0.55, 0.2, 0.15, hair, lambda x, y: y > 0.5)
    for eye in (0.43, 0.57):
        c.ellipse(eye, 0.46, 0.02, 0.022, '#2b2b2b')
    mouth = '#f4f1ee' if beard else '#8a3b2e'
    c.ring(0.5, 0.53, 0.06, 0.045, 0.014, mouth, lambda x, y: y > 0.545)
    if glasses:
        for eye in (0.43, 0.57):
            c.ring(eye, 0.46, 0.055, 0.05, 0.012, '#1f2937')
        c.rect(0.475, 0.452, 0.525, 0.464, '#1f2937')
    return c.png()


def logo(background, draw):
    c = Canvas('#ffffff')
    c.rect(0.04, 0.04, 0.96, 0.96, background, radius=0.2)
    draw(c)
    return c.png()


def parcel(c):
    c.rect(0.22, 0.34, 0.78, 0.78, '#c48a4a', radius=0.03)
    c.rect(0.22, 0.34, 0.78, 0.44, '#a86f35', radius=0.03)
    c.rect(0.45, 0.34, 0.55, 0.78, '#f6e7c8')


def newsletter(c):
    c.rect(0.24, 0.2, 0.76, 0.8, '#ffffff', radius=0.03)
    c.rect(0.31, 0.28, 0.69, 0.36, '#1e293b')
    for y in (0.44, 0.52, 0.6, 0.68):
        c.rect(0.31, y, 0.69 if y < 0.68 else 0.55, y + 0.035, '#94a3b8')


def receipt(c):
    c.rect(0.28, 0.18, 0.72, 0.74, '#ffffff')
    for i in range(4):  # a torn edge
        x = 0.28 + i * 0.11
        c.fill((x, 0.74, x + 0.11, 0.82), lambda px, py, x=x: py - 0.74 <= 0.08 - abs(px - x - 0.055) * 1.45, '#ffffff')
    c.rect(0.35, 0.28, 0.65, 0.34, '#047857')
    for y in (0.42, 0.5, 0.58):
        c.rect(0.35, y, 0.65, y + 0.03, '#a7f3d0')


# Each sender's picture, and whether it is a person's photo (gravatar) or a
# company's icon (favicon), as Meron shows them.
PEOPLE = {
    'alice': lambda: portrait('#bfdbfe', '#f1c2a7', '#3b241a', '#2563eb', 'bob', glasses=True),
    'bob': lambda: portrait('#bbf7d0', '#e0ac69', '#1c1917', '#166534', 'short'),
    'carol': lambda: portrait('#fbcfe8', '#c68642', '#111111', '#be185d', 'long'),
}
OTHERS = {
    'dana@riverside-print.example.com': ('gravatar', lambda: portrait('#fde68a', '#8d5524', '#28180f', '#ea580c', 'curly')),
    'eli@papermill.example.net': ('gravatar', lambda: portrait('#cbd5e1', '#ffdbac', '#b25022', '#475569', 'short', beard=True)),
    'priya@example.org': ('gravatar', lambda: portrait('#ddd6fe', '#b07040', '#141414', '#7c3aed', 'bun')),
    'no-reply@example.com': ('favicon', lambda: logo('#ea580c', parcel)),
    'letters@example.org': ('favicon', lambda: logo('#1e293b', newsletter)),
    'billing@example.net': ('favicon', lambda: logo('#059669', receipt)),
}
