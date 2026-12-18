"""Write assets/pattern.svg, the doodle wallpaper tile.

Every motif is original line art in a 20 px box centred on the origin.
Motifs land on a seamless tile with a minimum spacing that wraps around
the edges, at random sizes and turns. Small dots and rings fill the gaps.
The seed is fixed, so the tile only changes when this file does.

Run: python scripts/pattern.py
"""

import math
import random
from pathlib import Path

TILE = 420
SEED = 7

MOTIFS = {
    "bubble": '<path d="M-8-6h16a2.5 2.5 0 0 1 2.5 2.5v7a2.5 2.5 0 0 1-2.5 2.5h-8l-5 4v-4h-3a2.5 2.5 0 0 1-2.5-2.5v-7A2.5 2.5 0 0 1-8-6z"/><path d="M-5 0h0M0 0h0M5 0h0"/>',
    "heart": '<path d="M0 7C-7 2-9-2-7.5-5.2-6-8-2-7.8 0-4.5 2-7.8 6-8 7.5-5.2 9-2 7 2 0 7z"/>',
    "star": '<path d="M0-8.5 2.4-3 8.3-2.6 3.8 1.3 5.2 7.2 0 4 -5.2 7.2-3.8 1.3-8.3-2.6-2.4-3z"/>',
    "moon": '<path d="M3-8A8 8 0 1 0 8 4 6.5 6.5 0 0 1 3-8z"/>',
    "sun": '<circle r="3.6"/><path d="M0-8.5v2M0 6.5v2M-8.5 0h2M6.5 0h2M-6-6l1.4 1.4M4.6 4.6 6 6M-6 6l1.4-1.4M4.6-4.6 6-6"/>',
    "cloud": '<path d="M-6.5 5h12.5a4 4 0 0 0 .4-8 5.5 5.5 0 0 0-10.6-1.2A4.6 4.6 0 0 0-6.5 5z"/>',
    "leaf": '<path d="M-7 7C-8-3-2-8 8-8 8 2 3 8-7 7z"/><path d="M-7 7 3-3"/>',
    "flower": '<circle r="1.8"/><path d="M0-1.8C-2.5-4-1.5-8 0-8s2.5 4 0 6.2M1.8 0C4-2.5 8-1.5 8 0S4 2.5 1.8 0M0 1.8C2.5 4 1.5 8 0 8s-2.5-4 0-6.2M-1.8 0C-4 2.5-8 1.5-8 0s4-2.5 6.2 0"/>',
    "cup": '<path d="M-7-3h11v5a5 5 0 0 1-5 5h-1a5 5 0 0 1-5-5z"/><path d="M4-1h1.5a2.5 2.5 0 0 1 0 5H3.5"/><path d="M-3.5-8c-1 1.5 1 2 0 3.5M0-8c-1 1.5 1 2 0 3.5"/>',
    "plane": '<path d="M-9 1 9-7 3 8-1 2z"/><path d="M-1 2 9-7"/>',
    "note": '<path d="M-3 6V-6l8-2v11"/><circle cx="-5" cy="6" r="2.2"/><circle cx="3" cy="3" r="2.2"/>',
    "camera": '<rect x="-8.5" y="-4.5" width="17" height="12" rx="2.5"/><path d="M-3.5-4.5-2-7h4l1.5 2.5"/><circle cy="1.5" r="3.2"/>',
    "envelope": '<rect x="-8.5" y="-6" width="17" height="12" rx="2"/><path d="m-8-5 8 6 8-6"/>',
    "bell": '<path d="M-6 4V-1a6 6 0 0 1 12 0v5l1.5 2h-15z"/><path d="M-1.8 8.2a2 2 0 0 0 3.6 0"/>',
    "umbrella": '<path d="M-8.5 0a8.5 8.5 0 0 1 17 0c-1.4-1.2-3-1.2-4.2 0-1.4-1.2-3-1.2-4.3 0-1.3-1.2-2.9-1.2-4.3 0-1.2-1.2-2.8-1.2-4.2 0z"/><path d="M0 0v6.5a2 2 0 0 1-4 0"/>',
    "key": '<circle cx="-4.5" cy="-1" r="3.6"/><path d="M-1 0h9.5M5.5 0v3M8 0v2.5"/>',
    "bulb": '<path d="M-3 4.5v-1.5c0-1.6-3.5-3.2-3.5-6.8a6.5 6.5 0 0 1 13 0C6.5-.2 3 1.4 3 3v1.5z"/><path d="M-2.5 7h5"/>',
    "gift": '<rect x="-7.5" y="-2" width="15" height="9.5" rx="1.5"/><path d="M-8.5-5h17v3h-17zM0-5v12.5"/><path d="M0-5c-1.5-4-6-4-4.5-1M0-5c1.5-4 6-4 4.5-1"/>',
    "balloon": '<ellipse cy="-2.5" rx="5.5" ry="6.5"/><path d="M-1 4h2l-1 1.5zM0 5.5c-2 2 2 2.5 0 4.5"/>',
    "cat": '<path d="M-7 7V-3l-1-6 5 3h6l5-3-1 6v10z"/><path d="M-3.5 0h0M3.5 0h0M-1 3h2"/>',
    "fish": '<path d="M-8 0c3-5 9-5 12 0-3 5-9 5-12 0z"/><path d="M4 0l4.5-4v8z"/><path d="M-4.5-1h0"/>',
    "planet": '<circle r="4.6"/><path d="M-9 3c0 2 18-4 18-6 0-1.2-2.5-1.3-5-.7M-9 3c0 1.2 2.5 1.3 5 .7"/>',
    "bolt": '<path d="M2-9-5 1.5h4.5L-2 9 5-1.5H.5z"/>',
    "cupcake": '<path d="M-6 1h12l-1.8 7h-8.4z"/><path d="M-6.5 1a3.2 3.2 0 0 1 1.7-5.3A4.8 4.8 0 0 1 4.8-4.3 3.2 3.2 0 0 1 6.5 1z"/><path d="M0-6.5v-2"/>',
    "pencil": '<path d="M-6.5 8.5-8 8 -7.5 5.5 4.5-6.5 7-4z"/><path d="M2.5-4.5 5-2"/>',
    "headphones": '<path d="M-7.5 4V0a7.5 7.5 0 0 1 15 0v4"/><rect x="-8.5" y="2" width="4" height="6.5" rx="1.5"/><rect x="4.5" y="2" width="4" height="6.5" rx="1.5"/>',
    "clock": '<circle r="7.5"/><path d="M0-4v4l3 2"/>',
    "house": '<path d="M-7.5-1 0-7.5 7.5-1M-5.5-2.5v9.5h11v-9.5"/><path d="M-1.5 7V2.5h3V7"/>',
    "icecream": '<path d="M-4.5-1 0 9l4.5-10"/><path d="M-5.5-1a5.5 5.5 0 0 1 11 0z"/><path d="M-2.5 2.5l4 3"/>',
    "glasses": '<circle cx="-4.5" cy="1" r="3.5"/><circle cx="4.5" cy="1" r="3.5"/><path d="M-1 0q1-1 2 0M-8-.5-9-3M8-.5 9-3"/>',
    "anchor": '<circle cy="-6" r="2"/><path d="M0-4V8M-4-1h8M-7 3a7 6 0 0 0 14 0"/>',
    "pizza": '<path d="M0 8.5-7.5-6a17 17 0 0 1 15 0z"/><path d="M-6.4-3.7a14 14 0 0 1 12.8 0"/><circle cx="-1.5" cy="-1" r="1"/><circle cx="1.8" cy="2.8" r="1"/>',
    "donut": '<circle r="7.5"/><circle r="2.6"/><path d="M-4.5-4l1 .6M3-5.3l.6 1M5 2l-1 .4M-2 5l.4-1"/>',
    "rocket": '<path d="M0-9c4 3 4 9 2.5 12h-5C-4-0-4-6 0-9z"/><circle cy="-3" r="1.6"/><path d="M-2.5 3-5 6.5l.5-4.5M2.5 3 5 6.5l-.5-4.5M-1 5.5 0 8.5l1-3"/>',
    "smile": '<circle r="7.5"/><path d="M-3.5 2a4 4 0 0 0 7 0"/><path d="M-2.6-2h0M2.6-2h0"/>',
    "pin": '<path d="M0 9c-4-4.5-6-7.5-6-10.5a6 6 0 0 1 12 0C6 1.5 4 4.5 0 9z"/><circle cy="-1.5" r="2.2"/>',
    "shell": '<path d="M-8 3a8 8 0 0 1 16 0l-2 3.5h-12z"/><path d="M0-5v11.5M-4-4l-1.5 10.5M4-4l1.5 10.5"/>',
    "mushroom": '<path d="M-8 0a8 8 0 0 1 16 0z"/><path d="M-3 0v6a3 3 0 0 0 6 0V0"/><circle cx="-2.5" cy="-3.5" r="1"/><circle cx="3" cy="-2.5" r=".8"/>',
    "cactus": '<path d="M-2 8.5V-6a2 2 0 0 1 4 0V8.5M2 2.5h3a2 2 0 0 0 2-2V-3M-2 0h-3a2 2 0 0 1-2-2v-3"/><path d="M-5 8.5h10"/>',
    "gamepad": '<path d="M-5-4h10a4.5 4.5 0 0 1 4.3 5.8L8 6a2.2 2.2 0 0 1-3.8.6L2.5 4.5h-5L-4.2 6.6A2.2 2.2 0 0 1-8 6l-1.3-4.2A4.5 4.5 0 0 1-5-4z"/><path d="M-5-1v3M-6.5.5h3M4 0h0M6 0h0"/>',
    "feather": '<path d="M-7 8C-4 0 0-6 8-8 7 0 2 4-5 6"/><path d="M-7 8 2-1M-1 1.5h3.5M1.5-2h3"/>',
    "tree": '<path d="M0-9-6 0h3l-4 5.5h14L3 0h3z"/><path d="M0 5.5V9"/>',
    "snow": '<path d="M0-8.5v17M-7.4-4.2 7.4 4.2M-7.4 4.2 7.4-4.2"/><path d="M-2-6.5 0-4.5 2-6.5M-2 6.5 0 4.5 2 6.5"/>',
    "bike": '<circle cx="-5" cy="3" r="4"/><circle cx="5" cy="3" r="4"/><path d="M-5 3-1.5-3.5H4L5 3M-1.5-3.5-3-6h2.5M4-3.5 3-6.5h2"/>',
    "dice": '<rect x="-7" y="-7" width="14" height="14" rx="3"/><path d="M-3.2-3.2h0M3.2 3.2h0M0 0h0"/>',
    "book": '<path d="M0-5c-2.5-2-5.5-2.5-8.5-2v13c3-.5 6 0 8.5 2 2.5-2 5.5-2.5 8.5-2v-13c-3-.5-6 0-8.5 2zM0-5V8"/>',
    "sparkle": '<path d="M0-8c.8 5 3 7.2 8 8-5 .8-7.2 3-8 8-.8-5-3-7.2-8-8 5-.8 7.2-3 8-8z"/>',
    "lemon": '<circle r="7.5"/><circle r="5"/><path d="M0-5v10M-4.3-2.5l8.6 5M-4.3 2.5l8.6-5"/>',
    "paperclip": '<path d="M5-2.5-2 4.5a2.5 2.5 0 0 1-3.5-3.5L2.5-7a4 4 0 0 1 5.6 5.6L1 5.7"/>',
    "wave": '<path d="M-9 0c2-3 4-3 6 0s4 3 6 0 4-3 6 0"/><path d="M-9 4.5c2-3 4-3 6 0s4 3 6 0 4-3 6 0"/>',
}

FILLERS = [
    '<circle r="1.1"/>',
    '<circle r="2.2"/>',
    '<path d="M-2 0h4M0-2v4"/>',
    '<path d="M-3 0c1-1.5 2-1.5 3 0s2 1.5 3 0"/>',
]


def scatter(rng, count, gap, taken, tries=40000):
    """Points on a wrapping tile, at least `gap` from each other and from
    `taken`."""

    def far(p, others, d):
        for q in others:
            dx = abs(p[0] - q[0])
            dy = abs(p[1] - q[1])
            dx = min(dx, TILE - dx)
            dy = min(dy, TILE - dy)
            if dx * dx + dy * dy < d * d:
                return False
        return True

    out = []
    for _ in range(tries):
        if len(out) >= count:
            break
        p = (rng.uniform(0, TILE), rng.uniform(0, TILE))
        if far(p, out, gap) and far(p, taken, gap * 0.8):
            out.append(p)
    return out


def place(x, y, body, scale, turn, reach):
    """One motif, plus copies across the edges it crosses."""
    parts = []
    for dx in (-TILE, 0, TILE):
        for dy in (-TILE, 0, TILE):
            cx, cy = x + dx, y + dy
            if -reach < cx < TILE + reach and -reach < cy < TILE + reach:
                parts.append(
                    f'<g transform="translate({cx:.1f} {cy:.1f}) rotate({turn:.0f}) scale({scale:.2f})">{body}</g>'
                )
    return parts


def main():
    rng = random.Random(SEED)
    names = list(MOTIFS)
    spots = scatter(rng, 400, 31, [])
    rng.shuffle(spots)
    parts = []
    # Deal motifs in rounds, so each appears a similar number of times.
    deck = []
    for x, y in spots:
        if not deck:
            deck = names[:]
            rng.shuffle(deck)
        name = deck.pop()
        scale = rng.uniform(0.95, 1.2)
        turn = rng.uniform(-35, 35)
        # Stroke stays near 1.1 px whatever the scale.
        body = f'<g stroke-width="{1.1 / scale:.2f}">{MOTIFS[name]}</g>'
        parts += place(x, y, body, scale, turn, 14 * scale)
    gaps = scatter(rng, 160, 19, spots)
    for x, y in gaps:
        body = rng.choice(FILLERS)
        parts += place(x, y, f'<g stroke-width="1.1">{body}</g>', 1.0, rng.uniform(0, 180), 5)
    svg = (
        "<!-- Sup chat background, written by scripts/pattern.py. Original line\n"
        "     doodles on a seamless tile. The app tints it and draws it faint. -->\n"
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{TILE}" height="{TILE}" viewBox="0 0 {TILE} {TILE}"\n'
        '     fill="none" stroke="#ffffff" stroke-linecap="round" stroke-linejoin="round">\n'
        + "\n".join(parts)
        + "\n</svg>\n"
    )
    out = Path(__file__).resolve().parent.parent / "assets" / "pattern.svg"
    out.write_text(svg, encoding="utf-8")
    print(f"{len(spots)} motifs, {len(gaps)} fillers, {out.stat().st_size} bytes")


if __name__ == "__main__":
    main()
