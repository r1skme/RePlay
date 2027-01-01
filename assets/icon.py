"""Draws assets/replay.ico: a graphite tile, the ring of a replay buffer that is open at the top right, and "play"."""
import math
from pathlib import Path
from PIL import Image, ImageDraw

FINE = 8


def draw(size):
    s = size * FINE
    i = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(i)
    small = size <= 24
    edge = 0 if small else s * 0.04
    d.rounded_rectangle((edge, edge, s - 1 - edge, s - 1 - edge), radius=s * 0.22, fill=(24, 25, 28, 255))
    c, r, w = s / 2, s * (0.36 if small else 0.31), s * (0.115 if small else 0.085)
    # The ring, drawn as small discs so that its ends are round.
    for k in range(1201):
        a = math.radians(62 + (388 - 62) * k / 1200 - 90)
        x, y = c + r * math.cos(a), c + r * math.sin(a)
        d.ellipse((x - w / 2, y - w / 2, x + w / 2, y + w / 2), fill=(244, 243, 239, 255))
    t = r * (0.56 if small else 0.52)
    d.polygon([(c - t * 0.62, c - t), (c + t * 1.05, c), (c - t * 0.62, c + t)], fill=(245, 165, 36, 255))
    return i.resize((size, size), Image.LANCZOS)


sizes = [256, 128, 64, 48, 40, 32, 24, 20, 16]
pictures = [draw(n) for n in sizes]
here = Path(__file__).parent
pictures[0].save(here / "replay.ico", format="ICO", sizes=[(n, n) for n in sizes], append_images=pictures[1:])
pictures[0].save(here / "replay.png")
