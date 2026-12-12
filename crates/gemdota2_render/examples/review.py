"""Local, read-only side-by-side viewer. Never publish this private output."""
from html import escape
import json
import os
from pathlib import Path
import sys

folder = Path(sys.argv[1])
stock = Path(os.environ["GEMDOTA_GOLDENS"])
pairs = json.loads((folder / "index.json").read_text())
with (folder / "metrics.jsonl").open() as f:
    scores = {(r["scene"], r["tick"]): r for r in map(json.loads, f) if r["region"] == "frame"}

with (folder / "review.html").open("x", encoding="utf-8") as out:
    out.write("""<!doctype html><html lang="en"><meta charset="utf-8">
<title>Dota 6997 and gemdota2</title>
<style>
body {background:#10161a;color:#ebf2f6;font:16px system-ui;margin:1rem}
header {position:sticky;top:0;background:#10161a;display:flex}
header>* {flex:1;padding:.5em 0}
section {margin-bottom:1.6em}
div {display:grid;grid-template-columns:1fr 1fr;gap:3px}
img {width:100%;display:block}
p {color:#b3d3e2}
</style><h1>Matched cameras</h1>
<p>Diagnostic comparisons only. Select a frame for original resolution.
The renderer has full visibility and fixed water time. Lower ΔE2000 and higher SSIM indicate closer agreement.</p>
<header><strong>Stock Dota 6997</strong><strong>gemdota2</strong></header>
""")
    for cut in sorted(pairs, key=lambda r: (r["scene"], r["tick"])):
        item = scores[cut["scene"], cut["tick"]]
        assert item["identity"] == cut["identity"]
        name = escape(cut["scene"])
        source = escape(item["identity"] or "unbound provenance")
        out.write(f'<section><p>{name} · {source} · tick {cut["tick"]} · '
                  f'ΔE2000 {item["delta_e2000"]:.3f} · p95 {item["p95"]:.3f} · SSIM {item["ssim"]:.4f}</p><div>')
        ref = stock / cut["scene"] / "dota" / (cut["frame"] + ".png")
        for kind, path in (("Dota", ref), ("gemdota2", folder / cut["image"])):
            url = escape(path.resolve(strict=True).as_uri())
            out.write(f'<a href="{url}"><img loading="lazy" src="{url}" alt="{kind} {name}"></a>')
        out.write("</div></section>\n")
    out.write("</html>\n")
