"""List a maker's straight-on press renders (front, back, side) for measure.py.

Samsung's US newsroom is WordPress and lists its media publicly
(`/wp-json/wp/v2/media`); renders are named like
"galaxy-s24plus-onyxblack-front_HI" or "SM-A546_..._Back". The global and UK
newsrooms refuse that listing (Access Denied): don't work around it.

    python find_renders.py https://news.samsung.com/us "S24" "A35" front

prints "width height url" for each image whose name says front/back/side,
at least 1000 px wide. Angled views (L30/R30, "Angled") are listed too: skip
them, measure.py needs straight-on ones.
"""

from __future__ import annotations

import json
import sys
import urllib.parse
import urllib.request


def main(argv: list[str]) -> None:
    if len(argv) < 2:
        raise SystemExit(__doc__)
    base, terms = argv[0].rstrip("/"), argv[1:]
    seen: set[str] = set()
    for term in terms:
        for page in range(1, 30):
            url = base + "/wp-json/wp/v2/media?" + urllib.parse.urlencode({"search": term, "per_page": 100, "page": page})
            req = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
            try:
                items = json.load(urllib.request.urlopen(req, timeout=30))
            except Exception:  # past the last page, or refused
                break
            for m in items:
                src = m["source_url"]
                if src in seen:
                    continue
                seen.add(src)
                name = src.rsplit("/", 1)[-1].lower()
                size = m.get("media_details", {})
                if any(k in name for k in ("front", "back", "side")) and size.get("width", 0) >= 1000:
                    print(size.get("width"), size.get("height"), src)
            if len(items) < 100:
                break


if __name__ == "__main__":
    main(sys.argv[1:])
