"""Tests for measure.py on drawn phones whose buttons are known.

    python -m unittest discover tools/side-buttons
"""

import os
import sys
import unittest

from PIL import Image, ImageDraw

sys.path.insert(0, os.path.dirname(__file__))
import measure  # noqa: E402

W, H = 420, 900  # the drawn body
PAD = 60


def phone(buttons, back=False, cutout=False, bg=(245, 245, 247), split_rocker=False, flush=()):
    """A dark rounded phone on a plain background (or transparent), with
    buttons as (edge as seen from the front, from, to) proud of its sides."""
    size = (W + 2 * PAD, H + 2 * PAD)
    img = Image.new("RGBA", size, (0, 0, 0, 0) if cutout else bg + (255,))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([PAD, PAD, PAD + W - 1, PAD + H - 1], radius=60, fill=(30, 30, 34, 255))
    for edge, a, b in buttons:
        side = edge if not back else ("left" if edge == "right" else "right")
        y0, y1 = PAD + a * (H - 1), PAD + b * (H - 1)
        x0, x1 = (PAD + W - 3, PAD + W + 3) if side == "right" else (PAD - 4, PAD + 2)
        d.rectangle([x0, y0, x1, y1], fill=(50, 50, 56, 255))
        if split_rocker:  # a hairline across the middle, as between volume keys
            m = (y0 + y1) / 2
            d.rectangle([x0, m, x1, m + 1], fill=bg + (255,) if not cutout else (0, 0, 0, 0))
    for a, b in flush:  # a key level with the right side: a small gap cut in at each end
        for y in (PAD + a * (H - 1), PAD + b * (H - 1) - 3):
            d.rectangle([PAD + W - 3, y, PAD + W, y + 3], fill=bg + (255,))
    return img


class MeasureTest(unittest.TestCase):
    def check(self, img, want, view="front"):
        found, _ = measure.measure(img, view)
        got = [(b.edge, b.start, b.end) for b in found]
        self.assertEqual(len(got), len(want), got)
        for (ge, gs, gt), (we, ws, wt) in zip(got, sorted(want)):
            self.assertEqual(ge, we)
            self.assertAlmostEqual(gs, ws, delta=0.004)
            self.assertAlmostEqual(gt, wt, delta=0.004)

    def test_front_render(self):
        s24 = [("right", 0.215, 0.385), ("right", 0.425, 0.51)]
        self.check(phone(s24), s24)

    def test_back_render_is_mirrored(self):
        oneplus = [("left", 0.24, 0.38), ("right", 0.36, 0.45)]
        self.check(phone(oneplus, back=True), oneplus, view="back")

    def test_cutout_render(self):
        pixel = [("right", 0.22, 0.31), ("right", 0.36, 0.52)]
        self.check(phone(pixel, cutout=True), pixel)

    def test_a_split_rocker_is_one_button(self):
        rocker = [("right", 0.2, 0.36)]
        self.check(phone(rocker, split_rocker=True), rocker)

    def test_a_flush_key_is_found_by_its_end_gaps(self):
        img = phone([("right", 0.16, 0.28)], flush=[(0.34, 0.44)])
        found, _ = measure.measure(img)
        self.assertEqual([(b.flush) for b in found], [False, True], found)
        self.assertAlmostEqual(found[1].start, 0.34, delta=0.006)
        self.assertAlmostEqual(found[1].end, 0.44, delta=0.006)

    def test_no_buttons(self):
        self.check(phone([]), [])

    def test_entry_labels_bumps_top_down(self):
        found, _ = measure.measure(phone([("right", 0.215, 0.385), ("right", 0.425, 0.51)]))
        e = measure.entry(found, {"right": ["volume", "power"]}, "Galaxy S24", ["e1q"], ["SM-S921"], "test")
        self.assertEqual([b["button"] for b in e["buttons"]], ["volume", "power"])
        self.assertAlmostEqual(e["buttons"][1]["from"], 0.425, delta=0.004)


if __name__ == "__main__":
    unittest.main()
