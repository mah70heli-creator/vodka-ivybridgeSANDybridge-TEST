"""Validate a single GPU replay CSV and report paired dispatch times as JSON.

Supply aa then ab, with an even number of complete, alternating ABBA/BAAB
blocks per phase. Negative changes mean B took less time. All slots count.
Reported hashes and exact matches are checked for consistency only.
"""

from __future__ import annotations

import argparse
import csv
from dataclasses import dataclass
import json
import math
from pathlib import Path
import random
import re
from statistics import median


HEADER = (
    "phase,block,slot,variant,ticks,frequency,match,clock_mhz,vram_used_mib,"
    "vram_budget_mib,capture_hash,shader_hash"
).split(",")
ORDERS = ("ABBA", "BAAB")
BOOTSTRAPS = 5000
SEED = 711
MIN_BLOCKS = 8
CLOCK_LIMIT_PCT = 2
CLOCK_SPREAD_LIMIT_PCT = 10
VRAM_LIMIT_PCT = 90


@dataclass(frozen=True)
class Sample:
    ticks: int
    clock: float | None
    vram_pct: float | None


def positive_u64(value, name):
    if not re.fullmatch(r"[0-9]{1,20}", value) or not 0 < int(value) < 2**64:
        raise ValueError(f"invalid {name}")
    return int(value)


def telemetry(row, name):
    value = row[name]
    if value == "":
        return None
    if not re.fullmatch(r"[0-9]{1,20}(?:\.[0-9]{1,20})?", value):
        raise ValueError(f"invalid {name}")
    number = float(value)
    if number == 0 and name != "vram_used_mib":
        raise ValueError(f"invalid {name}")
    return number


def read_samples(stream):
    reader = csv.reader(stream, strict=True)
    if next(reader, None) != HEADER:
        raise ValueError("expected header " + ",".join(HEADER))
    phases = {"aa": [], "ab": []}
    shaders = {}
    capture = frequency = None
    for fields in reader:
        try:
            if len(fields) != len(HEADER):
                raise ValueError("wrong field count")
            row = dict(zip(HEADER, fields))
            phase = row["phase"]
            if phase not in phases or (phase == "aa" and phases["ab"]):
                raise ValueError("expected aa followed by ab")
            samples = phases[phase]
            block, slot = divmod(len(samples), 4)
            variant = ORDERS[block % 2][slot]
            if (row["block"], row["slot"], row["variant"]) != (str(block), str(slot), variant):
                raise ValueError(f"expected {phase} block {block} slot {slot} variant {variant}")
            if row["match"] != "1":
                raise ValueError("replay output mismatch or missing match")
            ticks = positive_u64(row["ticks"], "ticks")
            hz = positive_u64(row["frequency"], "frequency")
            for key in ("capture_hash", "shader_hash"):
                if not re.fullmatch("[0-9a-f]{64}", row[key]):
                    raise ValueError(f"invalid {key}")
            if capture is None:
                capture, frequency = row["capture_hash"], hz
            if (capture, frequency) != (row["capture_hash"], hz):
                raise ValueError("capture or frequency changed")
            shader = row["shader_hash"]
            label = "A" if phase == "aa" else variant
            if shaders.setdefault(label, shader) != shader:
                raise ValueError(f"inconsistent {label} shader hash")
            clock = telemetry(row, "clock_mhz")
            used = telemetry(row, "vram_used_mib")
            budget = telemetry(row, "vram_budget_mib")
            ratio = None if used is None or budget is None else 100 * used / budget
            samples.append(Sample(ticks, clock, ratio))
        except ValueError as error:
            raise ValueError(f"line {reader.line_num} {error}") from error

    for phase, samples in phases.items():
        if not samples or len(samples) % 8:
            raise ValueError(f"{phase} requires complete pairs of ABBA and BAAB blocks")
    if shaders["A"] == shaders["B"]:
        raise ValueError("ab requires a different B shader hash")
    return phases, capture, frequency, shaders


def percentile(values, fraction):
    """Nearest rank, including the maximum for small upper-tail samples."""
    return sorted(values)[math.ceil(fraction * len(values)) - 1]


def interval(changes):
    # Resample whole blocks within order so every replicate retains balance.
    rng = random.Random(SEED)
    even, odd = changes[::2], changes[1::2]
    draws = [
        median(rng.choices(even, k=len(even)) + rng.choices(odd, k=len(odd)))
        for _ in range(BOOTSTRAPS)
    ]
    return [percentile(draws, 0.025), percentile(draws, 0.975)]


def change(a, b):
    return 100 * (b - a) / a


def summarize(samples, hz):
    changes, clocks = [], []
    times = {"A": [], "B": []}
    for start in range(0, len(samples), 4):
        order = ORDERS[(start // 4) % 2]
        block = samples[start:start + 4]
        a, b = ([s for s, label in zip(block, order) if label == v] for v in "AB")
        changes.append(change(sum(s.ticks for s in a), sum(s.ticks for s in b)))
        if all(s.clock is not None for s in block):
            clocks.append(change(sum(s.clock for s in a), sum(s.clock for s in b)))
        for label, sample in zip(order, block):
            times[label].append(sample.ticks * 1_000_000 / hz)

    vram = [s.vram_pct for s in samples if s.vram_pct is not None]
    mhz = [s.clock for s in samples if s.clock is not None]
    by_order = {order: median(changes[i::2]) for i, order in enumerate(ORDERS)}
    return {
        "blocks": len(changes),
        "samples": len(samples),
        "dispatch_us": {
            label: {"median": median(t), "p95": percentile(t, 0.95), "max": max(t)}
            for label, t in times.items()
        },
        "block_change_pct": changes,
        "median_change_pct": median(changes),
        "interval_95_pct": interval(changes),
        "p95_abs_change_pct": percentile(list(map(abs, changes)), 0.95),
        "median_by_order_pct": by_order,
        "abba_minus_baab_pp": by_order["ABBA"] - by_order["BAAB"],
        "clock_complete_blocks": len(clocks),
        "clock_range_mhz": [min(mhz), max(mhz)] if mhz else None,
        "clock_median_change_pct": median(clocks) if clocks else None,
        "clock_p95_abs_change_pct": percentile(list(map(abs, clocks)), 0.95) if clocks else None,
        "vram_complete_samples": len(vram),
        "peak_vram_budget_pct": max(vram, default=None),
    }


def analyze(stream):
    phases, capture, hz, shaders = read_samples(stream)
    results = {phase: summarize(samples, hz) for phase, samples in phases.items()}
    aa, ab = results["aa"], results["ab"]
    flags = []
    ranges = [item["clock_range_mhz"] for item in results.values() if item["clock_range_mhz"]]
    if ranges and change(min(r[0] for r in ranges), max(r[1] for r in ranges)) >= CLOCK_SPREAD_LIMIT_PCT:
        flags.append("clock_drift")
    for phase, result in results.items():
        if result["blocks"] < MIN_BLOCKS:
            flags.append(f"{phase}_few_blocks")
        if result["clock_complete_blocks"] < result["blocks"]:
            flags.append(f"{phase}_clock_incomplete")
        if (result["clock_p95_abs_change_pct"] or 0) >= CLOCK_LIMIT_PCT:
            flags.append(f"{phase}_clock_imbalance")
        if result["vram_complete_samples"] < result["samples"]:
            flags.append(f"{phase}_vram_incomplete")
        if (result["peak_vram_budget_pct"] or 0) >= VRAM_LIMIT_PCT:
            flags.append(f"{phase}_memory_pressure")

    # Require both orders and the entire interval to clear observed A/A noise.
    noise = aa["p95_abs_change_pct"]
    bounds = [*ab["interval_95_pct"], *ab["median_by_order_pct"].values()]
    direction = "uncertain"
    if min(aa["blocks"], ab["blocks"]) >= MIN_BLOCKS:
        if min(bounds) > noise:
            direction = "longer"
        elif max(bounds) < -noise:
            direction = "shorter"
    if direction == "uncertain":
        flags.append("ab_direction_uncertain")
    return {
        "scope": "Single captured dispatch only. No gameplay inference.",
        "capture_hash": capture,
        "shader_hashes": shaders,
        "frequency_hz": hz,
        "method": {
            "change_pct": "100 * (sum B ticks - sum A ticks) / sum A ticks per block",
            "interval": "95% percentile bootstrap of median block change, stratified by order",
            "resamples": BOOTSTRAPS,
            "seed": SEED,
            "noise_floor": "A/A p95 absolute block change",
            "direction": "Both order medians and the interval must clear the noise floor "
                         "in the same direction. Raw timing does not adjust for telemetry.",
            "minimum_blocks_per_phase": MIN_BLOCKS,
            "clock_p95_abs_limit_pct": CLOCK_LIMIT_PCT,
            "clock_range_limit_pct": CLOCK_SPREAD_LIMIT_PCT,
            "vram_pressure_pct": VRAM_LIMIT_PCT,
        },
        **results,
        "raw_b_time_direction": direction,
        "verdict": "inconclusive" if flags else direction,
        "flags": flags,
    }


def check_run(report, run):
    """Reject even whole missing ABBA/BAAB pairs or a mixed run directory."""
    if not isinstance(run, dict):
        raise ValueError("expected a replay run object")
    for key, expected in (
        ("capture_hash", report["capture_hash"]),
        ("baseline_shader_hash", report["shader_hashes"]["A"]),
        ("candidate_shader_hash", report["shader_hashes"]["B"]),
        ("frequency_hz", report["frequency_hz"]),
        ("dispatches_per_phase", report["aa"]["samples"]),
        ("dispatches_per_phase", report["ab"]["samples"]),
        ("exact_match_every_sample", True),
        ("negative_control_rejected", True),
    ):
        value = run.get(key)
        if type(value) is not type(expected) or value != expected:
            raise ValueError(f"invalid or missing run.json field {key}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("samples", type=Path, help="ordered replay samples CSV")
    parser.add_argument("--output", type=Path, help="write JSON here instead of stdout")
    args = parser.parse_args(argv)
    try:
        with args.samples.open(encoding="utf-8-sig", newline="") as stream:
            result = analyze(stream)
        metadata = args.samples.with_name("run.json")
        check_run(result, json.loads(metadata.read_text(encoding="utf-8")))
        report = json.dumps(result, allow_nan=False, indent=2)
        if args.output is None:
            print(report)
        elif args.output.exists() and any(args.output.samefile(p) for p in (args.samples, metadata)):
            parser.error("output would overwrite an input file")
        else:
            args.output.write_text(report + "\n", encoding="utf-8")
    except (OSError, ValueError, csv.Error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
