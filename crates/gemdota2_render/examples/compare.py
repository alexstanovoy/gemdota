"""Read-only build-6997 distance check. Use the project's reference metrics module."""
import json
import os
from pathlib import Path

import numpy as np
from PIL import Image

from metrics import delta_e2000, srgb_to_lab, ssim

cache = Path(os.environ["GEMDOTA_GOLDENS"])
out = Path("target/match")
for scene in ("03a_terrain_river_vision_16x9_dpr1", "01_terrain_day_mid_16x9_dpr1"):
    root = cache / scene
    descriptor = json.loads((root / "golden.json").read_text())
    scenario = json.loads((root / "scenario.json").read_text())
    if descriptor["client_build"] != 6997:
        raise ValueError(f"{scene} has another build")
    reference_path, = (root / "dota").glob("frame_*.png")
    record = json.loads(reference_path.with_suffix(".json").read_text())
    ref, frame = (np.asarray(Image.open(path).convert("RGB")) for path in
                  (reference_path, out / (scene + ".png")))
    if ref.shape != frame.shape or ref.shape != (1080, 1920, 3):
        raise ValueError(f"{scene} has mismatched dimensions")
    # All pixels including uncovered areas. Bound scratch memory by scanline tiles.
    distance = np.empty(ref.shape[:2])
    for start in range(0, len(ref), 64):
        rows = slice(start, start + 64)
        distance[rows] = delta_e2000(srgb_to_lab(ref[rows]), srgb_to_lab(frame[rows]))
    _, similarity = ssim(ref, frame)
    equal = np.all(ref == frame, axis=2)
    for region, rect in {"frame": [0, 0, 1, 1], **scenario["regions"]}.items():
        left, top, right, bottom = (round(v*d) for v,d in zip(rect, (1920,1080,1920,1080)))
        roi = np.s_[top:bottom, left:right]
        print(json.dumps(dict(scene=scene, identity=descriptor["identity"], tick=record["tick"],
                              region=region, bounds=[left,top,right,bottom],
                              delta_e2000=float(distance[roi].mean()),
                              p95=float(np.percentile(distance[roi], 95)),
                              ssim=float(similarity[roi].mean()), equal_pixels=int(equal[roi].sum()),
                              pixels=equal[roi].size)))
