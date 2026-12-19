"""Screen aligned, same-named PNG triplets for human review.

The reference and control are independent captures of A, the candidate is B.
Names sort lexically. Only use --sequence for consecutive frames in that order.
Exit 0 means the report is complete, regardless of review flags. Exit 2 means
invalid inputs or an I/O failure. The caller owns capture identity and alignment.
"""

from __future__ import annotations

import argparse
from datetime import datetime
import hashlib
import json
import math
from pathlib import Path
import re
import struct
import sys
import zlib

import numpy as np
from PIL import Image


ROLES = ("reference", "control", "candidate")
# Heuristics in 8-bit RGB levels, for triage only. Include them in every report.
LIMITS = {
    "window_px": 8,
    "local_margin": 6,
    "global_margin": 2,
    "control_multiplier": 1.5,
    "scene_mae": 30,
    "scene_low_ssim_mae": 12,
    "scene_low_ssim": 0.5,
    "heatmap_gain": 8,
}


def read_png(path):
    with Image.open(path, formats=["PNG"]) as image:
        image.verify()
    with Image.open(path, formats=["PNG"]) as image:
        if image.n_frames != 1 or image.mode.startswith("I"):
            raise ValueError("expected a single 8-bit screenshot")
        return image.convert("RGB")


def window_sum(values):
    """Non-overlapping windows including partial right and bottom edges."""
    h, w = values.shape
    step = LIMITS["window_px"]
    rows = np.add.reduceat(values, np.arange(0, h, step), axis=0, dtype=np.float64)
    return np.add.reduceat(rows, np.arange(0, w, step), axis=1)


def window_area(shape):
    h, w = shape
    step = LIMITS["window_px"]
    heights = np.minimum(step, h - np.arange(0, h, step))
    widths = np.minimum(step, w - np.arange(0, w, step))
    return heights[:, None] * widths


def ssim_luma(a, b, area):
    """Area-weighted window SSIM with population moments and 8-bit PIL luma."""
    x = np.asarray(a.convert("L"), dtype=np.uint16)
    y = np.asarray(b.convert("L"), dtype=np.uint16)
    mx, my = window_sum(x) / area, window_sum(y) / area
    vx = window_sum(x * x) / area - mx * mx
    vy = window_sum(y * y) / area - my * my
    cov = window_sum(x * y) / area - mx * my
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    luminance = (2 * mx * my + c1) / (mx * mx + my * my + c1)
    structure = (2 * cov + c2) / (vx + vy + c2)
    return float(np.average(luminance * structure, weights=area))


def error_map(reference, other, previous=None):
    # Temporal error compares signed motion, so opposite changes cannot cancel.
    residual = np.subtract(np.asarray(other), np.asarray(reference), dtype=np.int16)
    if previous is not None:
        prev_ref, prev_other = previous
        residual -= np.subtract(np.asarray(prev_other), np.asarray(prev_ref), dtype=np.int16)
    np.abs(residual, out=residual)
    return residual.mean(axis=2, dtype=np.float32)


def measure(errors, area):
    aa, ab = errors
    control = window_sum(aa) / area
    candidate = window_sum(ab) / area
    margin = candidate - LIMITS["control_multiplier"] * control
    row, col = np.unravel_index(margin.argmax(), margin.shape)
    h, w = aa.shape
    step = LIMITS["window_px"]
    x, y = int(col) * step, int(row) * step
    local = {
        "flagged_windows": int(np.count_nonzero(margin >= LIMITS["local_margin"])),
        "worst_box_xyxy": [x, y, min(x + step, w), min(y + step, h)],
        "control_mae_rgb": float(control[row, col]),
        "candidate_mae_rgb": float(candidate[row, col]),
    }
    return {
        "control": {"mae_rgb": float(aa.mean(dtype=np.float64))},
        "candidate": {"mae_rgb": float(ab.mean(dtype=np.float64))},
        "local": local,
    }


def global_change(metrics):
    baseline = LIMITS["control_multiplier"] * metrics["control"]["mae_rgb"]
    return metrics["candidate"]["mae_rgb"] >= baseline + LIMITS["global_margin"]


def compare(images, previous):
    ref, control, candidate = images
    area = window_area((ref.height, ref.width))
    errors = [error_map(ref, other) for other in (control, candidate)]
    frame = measure(errors, area)
    flags = []
    for role, other in zip(ROLES[1:], (control, candidate)):
        metrics = frame[role]
        metrics["ssim_luma"] = ssim_luma(ref, other, area)
        mae = metrics["mae_rgb"]
        if mae >= LIMITS["scene_mae"] or (
            mae >= LIMITS["scene_low_ssim_mae"] and metrics["ssim_luma"] < LIMITS["scene_low_ssim"]
        ):
            flags.append(role + "_scene_mismatch")
    if global_change(frame):
        flags.append("global_change")
    if frame["local"]["flagged_windows"]:
        flags.append("local_change")

    excess = errors[1] - errors[0]
    heatmap = Image.fromarray(np.clip(excess * LIMITS["heatmap_gain"], 0, 255).astype(np.uint8))
    del errors, excess
    if previous is not None:
        prev_name, prev_images = previous
        motion = measure([
            error_map(ref, images[i], (prev_images[0], prev_images[i])) for i in (1, 2)
        ], area)
        motion["from"] = prev_name
        frame["temporal"] = motion
        if global_change(motion) or motion["local"]["flagged_windows"]:
            flags.append("temporal_change")

    frame["flags"] = flags
    frame["size"] = list(ref.size)
    return frame, heatmap


def write_artifacts(out, index, images, frame, heatmap):
    width, height = images[0].size
    strip = Image.new("RGB", (width * len(images), height))
    for column, image in enumerate(images):
        strip.paste(image, (column * width, 0))
    frame["side_by_side"] = f"{index:06d}-side-by-side.png"
    frame["heatmap"] = f"{index:06d}-heatmap.png"
    strip.save(out / frame["side_by_side"])
    heatmap.save(out / frame["heatmap"])


def check_rendering(data, directory):
    """A drained startup queue does not cover later render-phase work."""
    if data.get("ready") is not True:
        raise ValueError("unverified or incomplete rendering")
    samples = data.get("draw_samples")
    if not isinstance(samples, list) or not samples:
        raise ValueError("missing rendering samples")
    previous = None
    for sample in samples:
        if not isinstance(sample, list) or len(sample) != 5:
            raise ValueError("invalid rendering sample")
        age, draws, dropped, pending, indirect = sample
        if (type(age) not in (int, float) or not math.isfinite(age)
                or (previous is not None and age <= previous)
                or any(type(value) is not int or value < 0 for value in sample[1:])):
            raise ValueError("invalid rendering sample")
        if not draws or dropped or pending or indirect:
            raise ValueError(f"incomplete rendering at {age}s")
        previous = age

    # Developer captures can include unrounded totals even when every
    # per-frame average in the original release log rounds to zero.
    log = directory / "intervals.log"
    if data.get("require_interval_totals") or log.exists():
        check_intervals(data, log)


def check_intervals(data, log):
    """Check the original one-second log records, including zero-loss samples."""
    with log.open(encoding="utf-8-sig") as stream:
        count = 0
        previous_end = None
        frame_count = 0
        for line in stream:
            if not line.strip():
                continue
            if "render interval totals" not in line:
                raise ValueError("unexpected entry in intervals.log")
            fields = re.findall(r"\b(frames|pending|dropped_count|indirect_count)=([0-9]+)(?=\s|$)", line)
            totals = {key: int(value) for key, value in fields}
            if len(fields) != 4 or len(totals) != 4 or not totals["frames"]:
                raise ValueError("invalid interval totals")
            timestamp = datetime.fromisoformat(line.split()[0].replace("Z", "+00:00"))
            if timestamp.tzinfo is None:
                raise ValueError("missing interval time zone")
            if previous_end is not None:
                gap = (timestamp - previous_end).total_seconds()
                # Meter::frame samples once a second. A long stall or
                # missing report makes the sequence unsuitable for scoring.
                if not 0 < gap < 2:
                    raise ValueError(f"invalid interval spacing of {gap}s")
            previous_end = timestamp
            frame_count += totals.pop("frames")
            count += 1
            if any(totals.values()):
                raise ValueError(f"incomplete rendering in interval {count}: {totals}")
        if not count:
            raise ValueError("missing interval totals")
        if "interval_review" in data:
            review = data["interval_review"]
            if (not isinstance(review, dict) or review.get("intervals") != count
                    or review.get("frames") != frame_count):
                raise ValueError("interval evidence does not match the recorded run")
        data["intervals_checked"] = count
        data["interval_frames_checked"] = frame_count


def check_capture(dirs, points, sequence):
    """Bind the review to the exact captured triplets and run conditions."""
    evidence, errors = {}, []
    for role, directory in dirs.items():
        try:
            data = json.loads((directory / "run.json").read_text(encoding="utf-8-sig"))
            if not isinstance(data, dict) or not isinstance(data.get("frames"), dict):
                raise ValueError("expected run object and frame map")
            check_rendering(data, directory)
            if not isinstance(data.get("settings"), dict) or not data["settings"]:
                raise ValueError("missing settings")
            if not isinstance(data.get("run_id"), str) or not data["run_id"]:
                raise ValueError("missing run identity")
            digest = data.get("build_sha256")
            if not isinstance(digest, str) or len(digest) != 64 or len(bytes.fromhex(digest)) != 32:
                raise ValueError("invalid build hash")
            if set(data["frames"]) != set(points):
                raise ValueError("manifest and image sets differ")
            last = None
            for name in points:
                entry = data["frames"][name]
                if not isinstance(entry, dict) or not isinstance(entry.get("event"), str) or not entry["event"]:
                    raise ValueError("missing scene event")
                present = entry.get("present")
                if type(present) is not int or present < 0 or (last is not None and present <= last):
                    raise ValueError("invalid presentation order")
                if sequence and last is not None and present != last + 1:
                    raise ValueError("nonconsecutive motion sequence")
                last = present
                with (directory / name).open("rb") as stream:
                    checksum = hashlib.sha256()
                    for block in iter(lambda: stream.read(1024 * 1024), b""):
                        checksum.update(block)
                if checksum.hexdigest() != entry.get("sha256"):
                    raise ValueError(f"frame hash mismatch for {name}")
            evidence[role] = data
        except (ValueError, OSError) as exc:
            errors.append(dict(flag="invalid_capture", role=role, reason=str(exc)))
    if len(evidence) == len(ROLES):
        if len({run["run_id"] for run in evidence.values()}) != len(ROLES):
            errors.append(dict(flag="reused_capture"))
        if evidence["reference"]["build_sha256"].lower() != evidence["control"]["build_sha256"].lower():
            errors.append(dict(flag="control_build_mismatch"))
        if evidence["reference"].get("replacements_sha256") != evidence["control"].get("replacements_sha256"):
            errors.append(dict(flag="control_replacements_mismatch"))
        for role in ("control", "candidate"):
            if evidence[role]["settings"] != evidence["reference"]["settings"]:
                errors.append(dict(flag="settings_mismatch", role=role))
            for name in points:
                if evidence[role]["frames"][name]["event"] != evidence["reference"]["frames"][name]["event"]:
                    errors.append(dict(flag="event_mismatch", role=role, name=name))
    return evidence, errors


def analyze(dirs, out, sequence, require_metadata=False):
    frames, errors = [], []
    names = {}
    for role, directory in dirs.items():
        try:
            names[role] = {
                p.name for p in directory.iterdir() if p.suffix.lower() == ".png" and p.is_file()
            }
        except OSError as exc:
            errors.append(dict(flag="invalid_input", role=role, reason=exc.strerror))
            names[role] = set()
    points = sorted(set().union(*names.values()))
    if not points:
        errors.append(dict(flag="invalid_input", reason="no PNG frames"))
    evidence = None
    if require_metadata:
        evidence, failures = check_capture(dirs, points, sequence)
        errors.extend(failures)
    if sequence and len(points) < 2:
        errors.append(dict(flag="invalid_input", reason="sequence requires at least two frames"))

    previous = None
    for index, name in enumerate(points):
        images = []
        for role, directory in dirs.items():
            if name not in names[role]:
                errors.append(dict(flag="missing_frame", name=name, role=role))
                continue
            try:
                images.append(read_png(directory / name))
            except (OSError, ValueError, SyntaxError, OverflowError, struct.error,
                    zlib.error, Image.DecompressionBombError) as exc:
                errors.append(dict(flag="invalid_png", name=name, role=role, reason=type(exc).__name__))
        if len(images) != len(ROLES):
            previous = None
            continue
        sizes = {role: image.size for role, image in zip(ROLES, images)}
        if len(set(sizes.values())) != 1:
            errors.append(dict(flag="size_mismatch", name=name, sizes=sizes))
            previous = None
            continue
        if previous is not None and previous[1][0].size != images[0].size:
            errors.append(dict(flag="size_mismatch", name=name, previous=previous[0]))
            previous = None
        frame, heatmap = compare(images, previous)
        frame["name"] = name
        write_artifacts(out, index, images, frame, heatmap)
        frames.append(frame)
        previous = (name, images) if sequence else None

    flags = {error["flag"] for error in errors}
    for frame in frames:
        flags.update(frame["flags"])
    return {
        "schema_version": 1,
        "complete": not errors,
        "human_review_required": True,
        "sequence": sequence,
        "capture_metadata": evidence,
        "flags": sorted(flags),
        "errors": errors,
        "frames": frames,
        "thresholds": LIMITS,
        "side_by_side_order": ROLES,
        "heatmap_metric": "positive candidate minus control per-pixel RGB MAE, amplified and clipped",
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ROLES:
        parser.add_argument("--" + role, type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new report directory")
    parser.add_argument("--sequence", action="store_true", help="compare consecutive frame deltas")
    parser.add_argument("--require-metadata", action="store_true", help="validate run.json for all three captures")
    args = parser.parse_args(argv)
    dirs = {role: getattr(args, role) for role in ROLES}
    try:
        args.out.mkdir(parents=True, exist_ok=False)
        report = analyze(dirs, args.out, args.sequence, args.require_metadata)
        path = args.out / "report.json"
        path.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    except OSError as exc:
        print(f"visual_compare: {exc}", file=sys.stderr)
        return 2
    return 0 if report["complete"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
