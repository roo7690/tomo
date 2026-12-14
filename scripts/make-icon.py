#!/usr/bin/env python3
"""Generates the Tomo app icon (assets/icon/tomo.svg).

An ink ensō drawn as one tapering brush stroke, with a leaf in the gap at
the top: a pomodoro (tomato and stem) and the tanuki's leaf at once.
Flat colours only (AGENTS.md §5.3). Run, then render with
scripts/render-icon.sh.
"""

import math
import pathlib

SIZE = 1024
CX, CY = 512, 540          # ring centre, a little low to leave room for the leaf
R = 318                    # ring mid-radius
PAPER = "#F7F6F2"          # surface
INK = "#1A1A1A"
LEAF = "#5E9E7B"           # darker than accent-home so it holds at 16 px
START, SWEEP = 72.0, 326.0  # degrees; stroke runs clockwise from START


def brush_width(t: float) -> float:
    """Stroke width along the stroke, t in [0, 1]: a full, pressed start
    that lifts off into a fine tail."""
    return 6 + 112 * (1.0 - t) ** 0.8


def point(theta_deg: float, r: float) -> tuple[float, float]:
    a = math.radians(theta_deg)
    return CX + r * math.cos(a), CY - r * math.sin(a)


def enso() -> str:
    n = 240
    outer, inner = [], []
    for i in range(n + 1):
        t = i / n
        theta = START - SWEEP * t
        wobble = 7 * math.sin(math.radians(theta) * 2 + 0.6)
        w = brush_width(t)
        outer.append(point(theta, R + wobble + w / 2))
        inner.append(point(theta, R + wobble - w / 2))
    pts = outer + inner[::-1]
    d = "M" + " L".join(f"{x:.1f},{y:.1f}" for x, y in pts) + " Z"
    # Round brush heads at both ends.
    sx, sy = point(START, R + 7 * math.sin(math.radians(START) * 2 + 0.6))
    end = START - SWEEP
    ex, ey = point(end, R + 7 * math.sin(math.radians(end) * 2 + 0.6))
    return (
        f'<path d="{d}" fill="{INK}"/>\n'
        f'  <circle cx="{sx:.1f}" cy="{sy:.1f}" r="{brush_width(0) / 2:.1f}" fill="{INK}"/>\n'
        f'  <circle cx="{ex:.1f}" cy="{ey:.1f}" r="{brush_width(1) / 2:.1f}" fill="{INK}"/>'
    )


def leaf() -> str:
    # Stem rising out of the gap, then a leaf leaning right.
    bx, by = CX - 6, CY - R + 4
    return f"""<path d="M{bx},{by} C{bx - 4},{by - 40} {bx + 4},{by - 74} {bx + 18},{by - 104}"
        fill="none" stroke="{LEAF}" stroke-width="30" stroke-linecap="round"/>
  <path d="M{bx + 10},{by - 70}
           C{bx + 60},{by - 175} {bx + 170},{by - 190} {bx + 226},{by - 150}
           C{bx + 178},{by - 70} {bx + 80},{by - 38} {bx + 10},{by - 70} Z"
        fill="{LEAF}"/>
  <path d="M{bx + 30},{by - 78} C{bx + 95},{by - 120} {bx + 160},{by - 140} {bx + 212},{by - 148}"
        fill="none" stroke="{PAPER}" stroke-width="9" stroke-linecap="round"/>"""


def svg() -> str:
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}" viewBox="0 0 {SIZE} {SIZE}">
  <title>Tomo</title>
  <rect x="32" y="32" width="960" height="960" rx="216" fill="{PAPER}"/>
  {enso()}
  {leaf()}
</svg>
"""


if __name__ == "__main__":
    out = pathlib.Path(__file__).resolve().parent.parent / "assets" / "icon" / "tomo.svg"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(svg())
    print(out)
