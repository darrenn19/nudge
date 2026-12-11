"""Measure where a phone's side buttons are, from a straight-on render.

A phone's buttons stand slightly proud of its frame, so in a render taken
straight from the front or back they show as small bumps on the outline's
left or right edge. This finds the phone's outline (from transparency, or
from a plain background), follows its left and right edges row by row, and
reports every stretch where an edge bulges past its straight line: from and
to as shares of the body's height, top to bottom.

    python measure.py render.png --view front --right volume,power \
        --name "Galaxy S24" --devices e1q,e1s --models SM-S921

prints an entry for app/android/app/src/main/assets/side_buttons.json and
writes render.marked.png showing what it found, to check by eye. Labels go
to the bumps on that edge from the top down (a volume rocker is one bump:
"volume"). A back view is mirrored: its right edge is the front's left;
--view back swaps them, so edges are always as seen from the front.

Only for straight-on images (no perspective), the phone upright.
"""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import dataclass

import numpy as np
from PIL import Image, ImageDraw


@dataclass
class Bump:
    edge: str  # "left" or "right", as seen from the front
    top: int  # rows, in the image
    bottom: int
    depth: float  # px past the straight edge
    start: float  # shares of the body's height from its top
    end: float
    flush: bool = False  # a key level with the frame, found by the gaps at its ends


def body_mask(img: Image.Image, tolerance: int) -> np.ndarray:
    """True where the phone is: opaque pixels, or ones unlike the background."""
    rgba = np.asarray(img.convert("RGBA")).astype(np.int16)
    alpha = rgba[..., 3]
    if (alpha < 250).mean() > 0.05:  # a cut-out render: its transparency is the outline
        return alpha > 32
    rgb = rgba[..., :3]
    border = np.concatenate([rgb[:3].reshape(-1, 3), rgb[-3:].reshape(-1, 3), rgb[:, :3].reshape(-1, 3), rgb[:, -3:].reshape(-1, 3)])
    bg = np.median(border, axis=0)
    return np.abs(rgb - bg).max(axis=2) > tolerance


def edges(mask: np.ndarray) -> tuple[int, int, np.ndarray, np.ndarray]:
    """The body's top and bottom rows, and its leftmost and rightmost column in each row between."""
    h, w = mask.shape
    counts = mask.sum(axis=1)
    rows = np.nonzero(counts > 0.1 * counts.max())[0]
    if len(rows) < 20:
        raise SystemExit("no phone found: is the background plain, or the render a cut-out?")
    top, bottom = int(rows[0]), int(rows[-1])
    left = np.full(bottom - top + 1, np.nan)
    right = np.full(bottom - top + 1, np.nan)
    for i, y in enumerate(range(top, bottom + 1)):
        xs = np.nonzero(mask[y])[0]
        if len(xs):
            left[i], right[i] = xs[0], xs[-1]
    return top, bottom, left, right


def bumps_on(out: np.ndarray, top: int, height: int, edge: str, min_depth: float) -> list[Bump]:
    """Stretches where `out` (px outward from the edge's straight line) is a button."""
    found = []
    on = out >= min_depth
    gap = max(2, int(0.004 * height))  # a rocker's split, or a highlight, doesn't break a bump
    min_len = max(4, int(0.02 * height))
    i, n = 0, len(out)
    while i < n:
        if not on[i]:
            i += 1
            continue
        j = i
        end = i
        while j < n and (on[j] or (j - end) <= gap):
            if on[j]:
                end = j
            j += 1
        if end - i + 1 >= min_len:
            found.append(Bump(edge, top + i, top + end, float(np.nanmax(out[i : end + 1])), i / (height - 1), end / (height - 1)))
        i = end + 1
    return found


def flush_keys(out: np.ndarray, top: int, height: int, edge: str, bumps: list[Bump]) -> list[Bump]:
    """Keys level with the frame (a fingerprint power key): no bump, but the
    outline dips into the small gap at each end of the key. Two such notches
    a key's length apart, away from the corners and from any bump, are one."""
    dip = out <= -1
    notches = []  # (first row, last row), as indexes into out
    i, n = 0, len(out)
    longest = max(3, int(0.015 * height))
    while i < n:
        if not dip[i]:
            i += 1
            continue
        j = i
        while j < n and dip[j]:
            j += 1
        if 2 <= j - i <= longest and 0.08 * height < i < 0.92 * height:
            notches.append((i, j - 1))
        i = j
    taken = [(b.top - top, b.bottom - top) for b in bumps if b.edge == edge]
    found = []
    k = 0
    while k + 1 < len(notches):
        (a0, _), (_, b1) = notches[k], notches[k + 1]
        long_enough = 0.04 * height <= b1 - a0 <= 0.16 * height
        clear = all(b1 < t0 or a0 > t1 for t0, t1 in taken)
        if long_enough and clear:
            found.append(Bump(edge, top + a0, top + b1, 0.0, a0 / (height - 1), b1 / (height - 1), flush=True))
            k += 2
        else:
            k += 1
    return found


def measure(img: Image.Image, view: str = "front", tolerance: int = 24) -> tuple[list[Bump], tuple[int, int]]:
    mask = body_mask(img, tolerance)
    top, bottom, left, right = edges(mask)
    height = bottom - top + 1
    width = np.nanmedian(right - left)
    # The straight part of each side: away from the rounded corners.
    mid = slice(int(0.12 * height), int(0.88 * height))
    base_r = np.nanmedian(right[mid])
    base_l = np.nanmedian(left[mid])
    min_depth = max(1.5, 0.004 * width)
    found = bumps_on(right - base_r, top, height, "right", min_depth) + bumps_on(base_l - left, top, height, "left", min_depth)
    found += flush_keys(right - base_r, top, height, "right", found) + flush_keys(base_l - left, top, height, "left", found)
    if view == "back":  # seen from behind, left and right swap
        for b in found:
            b.edge = "left" if b.edge == "right" else "right"
    found.sort(key=lambda b: (b.edge, b.start))
    return found, (top, bottom)


def mark(img: Image.Image, found: list[Bump], span: tuple[int, int], view: str, path: str) -> None:
    """A copy of the render with the body's top and bottom, and each bump, marked."""
    out = img.convert("RGB")
    d = ImageDraw.Draw(out)
    w = out.width
    for y in span:
        d.line([(0, y), (w, y)], fill=(0, 160, 255), width=1)
    for b in found:
        image_side = b.edge if view == "front" else ("left" if b.edge == "right" else "right")
        x0, x1 = (w - 40, w - 4) if image_side == "right" else (4, 40)
        d.rectangle([x0, b.top, x1, b.bottom], outline=(255, 150, 0) if b.flush else (255, 40, 40), width=3)
    out.save(path)


def entry(found: list[Bump], labels: dict[str, list[str]], name: str, devices: list[str], models: list[str], source: str) -> dict:
    buttons = []
    for edge, names in labels.items():
        on_edge = [b for b in found if b.edge == edge]
        if len(on_edge) != len(names):
            raise SystemExit(f"{edge}: found {len(on_edge)} bump(s) {[(round(b.start, 3), round(b.end, 3)) for b in on_edge]}, labelled {len(names)}")
        for b, label in zip(on_edge, names):
            buttons.append({"button": label, "edge": edge, "from": round(b.start, 3), "to": round(b.end, 3)})
    return {"name": name, "devices": devices, "models": models, "source": source, "buttons": buttons}


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("image")
    ap.add_argument("--view", choices=["front", "back"], default="front")
    ap.add_argument("--tolerance", type=int, default=24, help="how unlike the background the phone must be (0-255)")
    ap.add_argument("--left", default="", help="labels for the left edge's bumps, top down (as seen from the front)")
    ap.add_argument("--right", default="", help="labels for the right edge's bumps, top down")
    ap.add_argument("--name", default="")
    ap.add_argument("--devices", default="", help="Build.DEVICE codes, comma-separated")
    ap.add_argument("--models", default="", help="Build.MODEL prefixes, comma-separated")
    ap.add_argument("--source", default="", help="where the render came from")
    a = ap.parse_args(argv)

    img = Image.open(a.image)
    found, span = measure(img, a.view, a.tolerance)
    mark(img, found, span, a.view, a.image.rsplit(".", 1)[0] + ".marked.png")
    for b in found:
        how = "flush (between the gaps at its ends)" if b.flush else f"{b.depth:.1f} px proud"
        print(f"{b.edge:5}  {b.start:.3f} - {b.end:.3f}  ({how})", file=sys.stderr)
    labels = {e: [x for x in v.split(",") if x] for e, v in (("left", a.left), ("right", a.right)) if v}
    if labels:
        split = lambda s: [x for x in s.split(",") if x]  # noqa: E731
        print(json.dumps(entry(found, labels, a.name, split(a.devices), split(a.models), a.source), indent=2))


if __name__ == "__main__":
    main()
