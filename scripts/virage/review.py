"""Create a detached review bundle, then record a human decision after inspection."""
import argparse
import importlib
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "evidence"), str(HERE), str(HERE.parent)]
import proof
from proof import require

ROLES = ("baseline", "candidate", "A", "A2", "B")


def offsets(seconds):
    late = [65, 100, 155] if seconds == 172 else []
    return [8, 20, 35] + late, [12, 32] + late


def decode(path, size, count, fps):
    """Decode the actual stream. Reject a constant image or static clip."""
    import numpy as np
    probe = subprocess.check_output(["ffprobe", "-v", "error", "-show_streams", "-of", "json", str(path)],
                                    timeout=30, stderr=subprocess.PIPE)
    stream, = proof.loads(probe)["streams"]
    require(stream["codec_name"] == "h264" and (stream["width"], stream["height"]) == size
            and stream["avg_frame_rate"] == f"{fps}/1" and int(stream["nb_frames"]) == count
            and abs(float(stream["duration"]) - count / fps) < 0.001, "MP4 stream")
    data = subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", str(path),
                                    "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"],
                                   timeout=90, stderr=subprocess.PIPE)
    frames = np.frombuffer(data, dtype=np.uint8).reshape(count, size[1], size[0])
    require(all(im.max() != im.min() and im.mean() > 2 for im in frames)
            and any(not np.array_equal(frames[0], im) for im in frames[1:]), "blank or frozen clip")


def media(run):
    from PIL import Image
    folder = run.root / "visuals"
    manifest = proof.read(folder / "manifest.json")
    p = run.p
    size = (p["settings"]["width"], p["settings"]["height"])
    require(size[0] >= 1280 and size[1] >= 720 and manifest["complete"] is True and manifest["errors"] == []
            and manifest["pid"] == p["pid"] and manifest["processStartUtc"] == p["processStartUtc"]
            and manifest["schedule"] == p["passes"] and manifest["passes"] == [x["index"] for x in p["passes"]]
            and manifest["runId"] == p["runId"], "capture identity")
    outputs = {}
    for kind, video in (("captures", False), ("clips", True)):
        expected = {(x["index"], off) for x in p["passes"] for off in offsets(x["seconds"])[int(video)]}
        for asset in manifest[kind]:
            index, off = asset["pass"], asset["offset_s"]
            require(type(index) is int and type(off) in (float, int) and (index, off) in expected,
                    "duplicate or unscheduled asset")
            expected.remove((index, off))
            start = run.raw["passes"][index - 1]["capture_start_qpc_ns"]
            name = f"p{index:02d}_" + ("clip_" if video else "") + f"t{int(off):03d}s." + ("mp4" if video else "png")
            path = proof.local(folder, name)
            require(asset["file"] == name and asset["sha256"] == proof.sha(path)
                    and asset["bytes"] == path.stat().st_size and (asset["width"], asset["height"]) == size
                    and asset["flight_qpc_ns"] == start, "capture substitution or clock mismatch")
            if video:
                require(asset["frames"] == asset["expected_frames"] == 50 and asset["fps"] == 10
                        and asset["seconds"] == 5 and asset["encoder"] == "libx264"
                        and asset["source_size"] == list(size), "clip settings")
                stamps = asset["frame_qpc_ns"]
                times = asset["frame_times_s"]
                require(len(stamps) == len(times) == 50 and times[0] == asset["actual_elapsed_s"] and all(50_000_000 <= y - x <= 200_000_000
                        for x, y in zip(stamps, stamps[1:])), "clip spacing")
                decode(path, size, 50, 10)
            else:
                stamps, times = [asset["qpc_ns"]], [asset["actual_elapsed_s"]]
                with Image.open(path) as image:
                    gray = image.convert("L")
                    lo, hi = gray.getextrema()
                    require(image.format == "PNG" and image.size == size and hi > lo and
                            gray.resize((1, 1)).getpixel((0, 0)) > 2, "blank or invalid PNG")
            for n, (stamp, elapsed) in enumerate(zip(stamps, times)):
                require(type(stamp) is int and abs((stamp - start) / 1e9 - elapsed) <= 0.0001
                        and abs(stamp - start - (off * 10 + n) * 100_000_000) <= 100_000_000,
                        "capture drift")
            outputs[name] = (path, stamps[0], p["passes"][index - 1]["route"], off)
        require(not expected, "missing scheduled asset")
    require({x.name for x in folder.iterdir()} == set(outputs) | {"manifest.json"}, "unlisted capture")
    return outputs


def tile_report(folder, report, assets):
    """Add native 16x16 tiles, preserving the adapter's own SSIM and local results."""
    import numpy as np
    from PIL import Image
    for i, item in enumerate(report["frames"]):
        images = []
        for files in assets:
            with Image.open(files[item["name"]][0]) as image:
                images.append(np.asarray(image.convert("RGB"), dtype=np.float32))
        height, width = images[0].shape[:2]
        ys, xs = np.arange(0, height, 16), np.arange(0, width, 16)
        area = np.outer(np.minimum(16, height - ys), np.minimum(16, width - xs))
        tiles = []
        for role, image in zip(("control", "candidate"), images[1:]):
            diff = image - images[0]
            item[role]["rmse"] = float(np.sqrt(np.mean(diff ** 2, dtype=np.float64)))
            err = np.abs(diff).mean(axis=2)
            sums = np.add.reduceat(np.add.reduceat(err, ys, axis=0), xs, axis=1)
            tiles.append(sums / area)
        excess = tiles[1] - tiles[0]
        y, x = np.unravel_index(excess.argmax(), excess.shape)
        item["tile16"] = dict(x=int(xs[x]), y=int(ys[y]), control=float(tiles[0][y, x]),
                              candidate=float(tiles[1][y, x]), excess=float(excess[y, x]))
        item["heatmap16"] = f"{i:06d}-heatmap16.png"
        heat = np.repeat(np.repeat(excess, 16, axis=0), 16, axis=1)[:height, :width]
        Image.fromarray(np.clip(heat * 8, 0, 255).astype(np.uint8)).save(folder / item["heatmap16"])
    proof.atomic(folder / "report.json", report)


def prepare_diff(out, runs, assets):
    import visual_compare
    argv = []
    for role, run, files in zip(("reference", "control", "candidate"), runs, assets):
        folder = out / role
        folder.mkdir(parents=True)
        p = run.p
        frames = {}
        for name, (path, stamp, route, off) in files.items():
            if path.suffix != ".png":
                continue
            shutil.copyfile(path, folder / name)
            tick = max(t for t in run.streams[run.chain] if t * 1_000_000_000 // run.hz <= stamp)
            present = run.streams[run.chain].index(tick)
            frames[name] = dict(event=f"{route}/{off}", present=present, sha256=proof.sha(path))
        start = run.samples[0]["qpcNs"]
        draws, lines = [], []
        for row in run.samples:
            elapsed = (row["qpcNs"] - start) / 1e9
            draws.append([elapsed, row["draws"], row["dropped_count"], row["pending"], row["indirect_count"]])
            stamp = proof.timestamp(row["utc"])
            counts = " ".join(f"{k}={row[k]}" for k in ("frames", "pending", "dropped_count", "indirect_count"))
            lines.append(f"{stamp.isoformat()} render interval totals {counts}\n")
        (folder / "intervals.log").write_text("".join(lines), encoding="utf-8")
        exe = next(x for x in p["package"]["files"] if x["path"] == "vodka.exe")
        proof.atomic(folder / "run.json", dict(run_id=p["runId"], build_sha256=exe["sha256"],
                     replacements_sha256=p["package"]["sidecarsSha256"], frames=frames, ready=True,
                     draw_samples=draws, settings=p["settings"], require_interval_totals=True,
                     interval_review=dict(intervals=len(lines), frames=sum(s["frames"] for s in run.samples))))
        argv.extend(["--" + role, str(folder)])
    require(visual_compare.main(argv + ["--out", str(out / "diff"), "--require-metadata"]) == 0, "visual diff")
    tile_report(out / "diff", proof.read(out / "diff/report.json"), assets)


def inspect(runs, cmp):
    a, b, va, control, vb = runs
    cmp.distinct(runs)
    require(not any(x.errors for x in runs) and tuple(x.p["role"] for x in runs) == ("A", "B", "A", "A2", "B"),
            "invalid visual trio")
    cmp.match(a, b)
    target = "vodka-rain-gate" if a.track == "vodka-rain-gate" else "vodka-visual-all-zones"
    for x, scored in ((va, a), (control, a), (vb, b)):
        cmp.match(scored, x, False)
        require(x.track == target and scored.p["package"] == x.p["package"]
                and x.p["passes"][:len(scored.p["passes"])] == scored.p["passes"], "visual package or route")
    return [media(x) for x in runs[2:]]


def inputs(root, runs, assets, diff, cmp):
    refs = [cmp.artifact(root, run.file, role) for role, run in zip(ROLES, runs)]
    for role, run, files in zip(ROLES[2:], runs[2:], assets):
        refs.append(cmp.artifact(root, run.root / "visuals/manifest.json", role + "/manifest"))
        for name, (path, _, route, off) in files.items():
            refs.append(cmp.artifact(root, path, f"{role}/{route}/{off}/{name}"))
    report = proof.read(proof.local(diff, "report.json"))
    require(report["complete"] is True and report["errors"] == [] and
            [x["name"] for x in report["frames"]] == sorted(k for k in assets[0] if k.endswith(".png")),
            "incomplete diff")
    require(not any(flag.endswith("_scene_mismatch") for flag in report["flags"]), "mismatched visual scenes")
    for role, run in zip(("reference", "control", "candidate"), runs[2:]):
        metadata = report["capture_metadata"][role]
        require(metadata["run_id"] == run.p["runId"] and metadata["settings"] == run.p["settings"],
                "foreign diff metadata")
        for name, frame in metadata["frames"].items():
            require(frame["sha256"] == proof.sha(proof.local(run.root / "visuals", name)), "diff input changed")
    refs.append(cmp.artifact(root, diff / "report.json", "diff"))
    for item in report["frames"]:
        for key in ("heatmap", "side_by_side", "heatmap16"):
            refs.append(cmp.artifact(root, proof.local(diff, item[key]), "diff/" + item[key]))
    return sorted(refs, key=lambda x: x["path"])


def binding(payload, refs):
    return proof.digest(dict(artifacts=refs, **{k: payload[k] for k in ("policySha256", "subjects", "coverage")}))


def collect(paths, output, cmp):
    root = output.parent.resolve()
    runs = [cmp.Run(path, "scored" if i < 2 else "visual") for i, path in enumerate(paths)]
    require(not output.exists() and all(not output.resolve().is_relative_to(x.root) for x in runs), "unsafe output")
    assets = inspect(runs, cmp)
    folder = root / (output.stem + "-analysis")
    require(not folder.exists(), "use a fresh report location")
    prepare_diff(folder, runs[2:], assets)
    refs = inputs(root, runs, assets, folder / "diff", cmp)
    p = dict(reviewer=None, reviewedUtc=None, decision="pending", findings=[],
             coverage=[x["route"] for x in runs[2].p["passes"]], policySha256=proof.sha(cmp.POLICY),
             subjects=[x.subject for x in runs[:2]])
    p["bundleSha256"] = binding(p, refs)
    return proof.validate(proof.envelope("review", p, refs, __file__), root)


def replay(doc, root, cmp):
    p, refs = doc["payload"], doc["artifacts"]
    require(binding(p, refs) == p["bundleSha256"], "forged review binding")
    paths = {x["role"]: root / x["path"] for x in refs}
    runs = [cmp.Run(paths[role].parent, "scored" if i < 2 else "visual") for i, role in enumerate(ROLES)]
    assets = inspect(runs, cmp)
    require(refs == inputs(root, runs, assets, paths["diff"].parent, cmp)
            and p["subjects"] == [x.subject for x in runs[:2]]
            and p["coverage"] == [x["route"] for x in runs[2].p["passes"]]
            and p["policySha256"] == proof.sha(cmp.POLICY), "forged review subjects")
    if p["decision"] == "pending" or not p["reviewer"] or not p["reviewedUtc"]:
        return "review"
    require(p["findings"] and proof.timestamp(doc["createdUtc"]) <= proof.timestamp(p["reviewedUtc"])
            <= proof.timestamp(proof.now()), "missing findings or invalid review time")
    return "pass" if p["decision"] == "approved" else "fail"


def validate(path, scored, cmp):
    doc = proof.validate(proof.read(path), kind="review")
    p = doc["payload"]
    if p["subjects"] != [x.subject for x in scored]:
        # Reject edited subjects, but do not reopen a previous pair's pruned artifacts.
        require(binding(p, doc["artifacts"]) == p["bundleSha256"], "forged review binding")
        return "review"
    for ref in doc["artifacts"]:
        proof.verify(path.parent, ref)
    return replay(doc, path.parent.resolve(), cmp)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    build = sub.add_parser("collect")
    build.add_argument("runs", nargs=5, type=Path, help="scored A B followed by visual A A2 B")
    build.add_argument("--out", type=Path, required=True)
    decide = sub.add_parser("decide")
    decide.add_argument("bundle", type=Path)
    decide.add_argument("--reviewer", required=True)
    decide.add_argument("--decision", choices=["approved", "defect"], required=True)
    decide.add_argument("--finding", action="append", required=True)
    decide.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    try:
        cmp = importlib.import_module("compare-virage-runs")
        if args.command == "collect":
            doc = collect(args.runs, args.out, cmp)
        else:
            root = args.bundle.parent.resolve()
            require(args.out.parent.resolve() == root and not args.out.exists(), "use a fresh sibling")
            doc = proof.validate(proof.read(args.bundle), root, "review")
            require(doc["payload"]["decision"] == "pending", "expected unsigned bundle")
            doc["payload"].update(decision=args.decision, findings=args.finding,
                                  reviewedUtc=proof.now(), reviewer=args.reviewer)
            proof.validate(doc)
            replay(doc, root, cmp)
        proof.atomic(args.out, doc)
        if args.command == "decide":
            proof.review_outcome(doc, args.out)
        return 0
    except Exception as exc:
        print(f"INVALID: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
