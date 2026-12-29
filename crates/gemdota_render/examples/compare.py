"""Read-only client-build distance measurements with the reference metrics module."""
import json
import os
from pathlib import Path
import sys

import numpy as np
from PIL import Image

from metrics import delta_e2000, srgb_to_lab, ssim

SUPPORTED_BUILDS = {6997, 7029}


def expected_build(descriptor, row):
    env_build = os.environ.get("GEMDOTA_CLIENT_BUILD")
    if env_build is not None:
        return int(env_build)
    if "client_build" in row:
        return int(row["client_build"])
    return int(descriptor["client_build"])


def compare(out, row):
    root = Path(os.environ["GEMDOTA_GOLDENS"]) / row["scene"]
    descriptor = json.loads((root / "golden.json").read_text())
    scenario = json.loads((root / "scenario.json").read_text())
    ref_path = root / "dota" / (row["frame"] + ".png")
    record = json.loads(ref_path.with_suffix(".json").read_text())
    # These are the exact fields consumed by the renderer. Requested target
    # can disagree with the clamped eye, and does not enter the view matrix.
    pose = ("eye", "pitch", "yaw", "fov", "distance", "time_of_day")
    build = int(descriptor["client_build"])
    target_build = expected_build(descriptor, row)
    allowed_build = (build == target_build and (os.environ.get("GEMDOTA_CLIENT_BUILD") is not None or build in SUPPORTED_BUILDS))
    if (not allowed_build or descriptor["identity"] != row["identity"]
            or any(record["camera"][key] != row["camera"][key] for key in pose)
            or record["tick"] != row["tick"]
            or record["physical_size"] != row["size"] or scenario["id"] != record["scenario"]):
        raise ValueError(f"capture provenance changed for {ref_path}")
    width, height = row["size"]
    ref, frame = (np.asarray(Image.open(path).convert("RGB")) for path in
                  (ref_path, out / row["image"]))
    if ref.shape != frame.shape or ref.shape != (height, width, 3):
        raise ValueError(f"mismatched dimensions for {ref_path}")
    # Include uncovered pixels. Bound colour-space scratch by scanline tiles.
    distance = np.empty(ref.shape[:2])
    for start in range(0, len(ref), 64):
        rows = slice(start, start + 64)
        distance[rows] = delta_e2000(srgb_to_lab(ref[rows]), srgb_to_lab(frame[rows]))
    _, similarity = ssim(ref, frame)
    equal = np.all(ref == frame, axis=2)
    for region, rect in {"frame": [0, 0, 1, 1], **scenario["regions"]}.items():
        left, top, right, bottom = (round(v*d) for v, d in zip(rect, (width, height)*2))
        roi = np.s_[top:bottom, left:right]
        print(json.dumps(dict(scene=row["scene"], identity=row["identity"], tick=record["tick"],
                              region=region, bounds=[left, top, right, bottom],
                              delta_e2000=float(distance[roi].mean()),
                              p95=float(np.percentile(distance[roi], 95)),
                              ssim=float(similarity[roi].mean()), equal_pixels=int(equal[roi].sum()),
                              pixels=equal[roi].size)), flush=True)


directory = Path(sys.argv[1])
records = json.loads((directory / "index.json").read_text())
for entry in sorted(records, key=lambda r: (r["scene"], r["tick"])):
    compare(directory, entry)
