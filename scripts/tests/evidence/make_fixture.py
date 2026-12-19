"""Inert offline v1 recordings. Synthetic route hashes exist only in the test process."""
import argparse
import csv
import datetime as dt
import importlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import uuid
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(SCRIPTS / "evidence"), str(SCRIPTS / "virage")]
import proof
import telemetry
import review

cmp = importlib.import_module("compare-virage-runs")
HZ = 1_000_000
REV = "a" * 40
os.environ["VODKA_EVIDENCE_FIXTURE"] = "1"


def scratch():
    return "F:/Temp" if os.name == "nt" and Path("F:/Temp").is_dir() else None


def uid(n):
    return str(uuid.UUID(int=n))


def package(root, variant="a"):
    root.mkdir(exist_ok=True)
    for name in ("vodka.exe", "vodka-launcher.exe", "shader-replace/base.dxil",
                 "shader-replace/nvidia-od/test.dxil"):
        path = root / name
        path.parent.mkdir(exist_ok=True, parents=True)
        if not path.exists():
            path.write_bytes(("inert VODKA-BUILD-ID: fixture " + variant + name).encode())
    return proof.package(root, variant * 40, "fixture", "0.7.8")


def settings(lazy=False):
    return dict(width=1280, height=720, internalScale=50, preset="default", upscaler="dlss",
                quality="performance", rr=False, fg=False, frameCap=60, sync=False, hdr=False,
                overrides=[], weather="track", time="track", profile="series-x", adapter="RTX 4080",
                driver="fixture", vramMB=16384, lazy=lazy)


def profile():
    lock = dict(name="1080q-60", settings=dict(settings(), width=1920, height=1080,
                                            internalScale=67, quality="quality", frameCap=60, upscaler="dlss"))
    return dict(lock, sha256=proof.digest(lock))


def synthetic():
    lock = proof.read(cmp.HERE / "tracks.lock.json")
    for track in lock["tracks"].values():
        for x in track["passes"]:
            x["routeSha256"] = proof.digest({"fixture": cmp.route(x)})
    return patch.object(cmp, "LOCK", lock)


def summary(ticks):
    values = sorted(ticks)
    n = len(values)
    return dict(swap_chain="chain", samples=n, fps_mean=n * HZ / sum(values),
                **{f"frametime_p{q}_ms": values[(q * n - 1) // 100] * 1000 / HZ for q in (50, 95, 99)})


def schedule(root, p, hitches, house_stalls, extra_us):
    name = p["track"]["name"]
    start = origin = p["pid"] * 1000 * HZ
    events, passes, all_ticks = [], [], []
    def event(kind, label, tick):
        return dict(event=kind, name=label, qpc_ticks=tick, qpc_hz=HZ)
    events.append(event("anchor", "player", origin - 2 * HZ))
    with (root / "presents.csv").open("w", newline="") as a, (root / "frames.csv").open("w", newline="") as b:
        raw, frames = csv.writer(a), csv.writer(b)
        raw.writerow("qpc_ticks qpc_hz swap_chain sync_interval flags".split())
        frames.writerow("elapsed_seconds qpc_ticks qpc_hz swap_chain frametime_ms pass phase".split())
        for expected in cmp.LOCK["tracks"][name]["passes"]:
            item = expected.copy()
            item.pop("routeSha256")
            index, seconds = item["index"], item["requested_seconds"]
            item.update(route=dict(fixture=cmp.route(item)), status="complete")
            events.append(event("pass", str(index), start - HZ))
            house = cmp.route(item) == "jason-house"
            duration = seconds * HZ + (extra_us if house else 0)
            markers = [event("checkpoint" if n else "phase", k, start + n * duration // 4)
                       for n, k in enumerate(cmp.PHASES)]
            markers.append(event("finish", "flyover", start + duration))
            markers[:0] = [event("setup", "teleport", start - HZ // 2),
                           event("phase", "warmup", start - HZ // 4)]
            item.update(events=markers, capture_start_qpc_ns=start * 1000,
                        capture_end_qpc_ns=(start + duration) * 1000)
            events.extend(markers)
            # Keep two isolated stalls below the p99.9 rank in the house fixture.
            num = seconds * (50 if house and house_stalls else 25) - 1
            slow = [50000] * hitches if cmp.route(item) == "fast-drive" else []
            if house:
                slow = [100000] * house_stalls
            step, rem = divmod(duration - 40000 - sum(slow), num - len(slow))
            ticks = slow + [step + 1] * rem + [step] * (num - len(slow) - rem)
            phases = {k: [] for k in cmp.PHASES}
            last = None
            tick = start
            for interval in [None] + ticks:
                tick += interval or 0
                phase = cmp.PHASES[(tick - start) * 4 // duration]
                raw.writerow([tick, HZ, "chain", 0, 0])
                frames.writerow([(tick - origin) / HZ, tick, HZ, "chain",
                                 interval / 1000 if interval else "", index, phase])
                if last == phase:
                    phases[phase].append(interval)
                last = phase
            item.update(summary=dict(**summary(ticks), phases={k: summary(v) for k, v in phases.items()}))
            passes.append(item)
            all_ticks.extend(ticks)
            start += duration + 2 * HZ
    events.append(event("finish", "session", start))
    (root / "scenario.jsonl").write_bytes(b"".join(proof.canonical(x) + b"\n" for x in events))
    dll = cmp.LOCK["tools"]["local/tools/virage.dll"]
    exe = next(f["sha256"] for f in p["package"]["files"] if f["path"] == "vodka.exe")
    env = ["LARP_RAIN_FIX", "LARP_WEATHER"] if name == "vodka-rain-gate" else []
    return dict(schema=2, id=p["runId"], status="complete", track=p["track"], passes=passes,
                scenario=dict(events=events), summary=summary(all_ticks), save_mode="direct",
                frame_source=cmp.FRAME_SOURCE, boot_dll_sha256=dll, title_settings_sha256="c" * 64,
                limits=dict(background_cpu_percent=20, background_gpu_engine_percent=25),
                requested_seconds=sum(x["requested_seconds"] for x in passes),
                build=dict(executable_sha256=exe, victory_sha256=exe, virage_dll_sha256=dll),
                launch=dict(args=[], victory_args=[], title_args=[], inject=False, env_prefix=["LARP_"],
                            launcher="victory", subcommand="run", load_dlls_env=["VICTORY_LOAD_DLLS", "KELVAROQ_LOAD_DLLS"],
                            mods_dir=dict(present=[], added=["virage.dll"]), environment_keys=env),
                capture_start_qpc_ns=origin * 1000, capture_end_qpc_ns=passes[-1]["capture_end_qpc_ns"])


def logs(root, p, start, end):
    rows = [dict(event="effective", settings=p["settings"], payloadSha256=p["package"]["payloadSha256"],
                 manifest="current", entries=2, manifest_skipped=1, profileHit=True, sourceFallbackTested=p["mode"] == "restart"),
            dict(event="startup"), dict(event="render phases")]
    for n, row in enumerate(rows):
        row.update(qpcNs=start - (3 - n) * 1000000000)
    for n in range((end - start) // 1000000000 + 2):
        rows.append(dict.fromkeys(telemetry.ZERO, 0) | dict(event="sample", qpcNs=start + n * 1000000000,
                    settingsSha256=p["settingsSha256"], present=(n + 1) * 25, draws=2000, frames=25,
                    RayTracing=500, Bind=100, used=60, capacity=100, pressure=0, card_refused=0, disk_loaded=3))
    rows.append(dict(event="end", qpcNs=rows[-1]["qpcNs"] + 1, pipelines=2, translated=2,
                     replacement_refused=0, write_failed=0, shader_store_failures=0))
    for checkpoint in rows[1:3]:
        checkpoint.update(replacement_refused=0, shader_misses=0, shader_store_failures=0, order_violations=0)
    for row in rows:
        utc = proof.timestamp(p["processStartUtc"]) + dt.timedelta(seconds=(row["qpcNs"] - rows[0]["qpcNs"]) / 1e9)
        row.update(utc=utc.isoformat().replace("+00:00", "Z"))
        row.update(pid=p["pid"], processStartUtc=p["processStartUtc"])
    p["telemetry"] = dict(samples=len(rows) - 4, startQpcNs=start, endQpcNs=end, logSha256="0" * 64)
    write_rows(root, rows)


def write_rows(root, rows):
    (root / "victory.log").write_bytes(b"".join(telemetry.MARKER.encode() + proof.canonical(x) + b"\n"
                                               for x in rows))


def rehash(root, doc=None):
    doc = doc or proof.read(root / "evidence.json")
    for ref in doc["artifacts"]:
        ref.update(proof.reference(root, ref["path"], ref["role"]))
    doc["payload"]["telemetry"]["logSha256"] = proof.sha(root / "victory.log")
    proof.atomic(root / "evidence.json", doc)
    return doc


def run(root, n, role="A", mode="scored", track="vodka-rain-gate", hitches=0, lazy=False,
        *, house_stalls=0, extra_us=0, preset="720cpu-60"):
    root.mkdir(parents=True)
    pkg = package(root.parent / ("pkg-b" if role == "B" else "pkg-a"), "b" if role == "B" else "a")
    now = dt.datetime(2025, 1, 1) + dt.timedelta(hours=n)
    def stamp(s):
        return (now + dt.timedelta(seconds=s)).isoformat() + "Z"
    p = dict(runId=f"recording-{n}", pid=100 + n, startedUtc=stamp(0), processStartUtc=stamp(1),
             endedUtc=stamp(850), exitCode=0, package=pkg, role=role, mode=mode, cacheSeedSha256="c" * 64,
             cacheInstanceId=uid(n if mode in ("scored", "visual") else 1), settings=settings(lazy),
             settingsSha256=proof.digest(settings(lazy)), passes=cmp.schedule(track),
             track={"name": track, "sha256": cmp.LOCK["tracks"][track]["sha256"]},
             toolset=dict(recorderSha256=proof.digest(cmp.LOCK["tools"]), runtimeSha256="d" * 64,
                          policySha256=proof.sha(cmp.POLICY)))
    lock = dict(name=preset, settings=dict(p["settings"], weather="track"))
    lock["sha256"] = proof.digest(lock)
    if mode in ("scored", "visual") and track == "vodka-rain-gate":
        p["settings"]["weather"] = "rain"
        p["settingsSha256"] = proof.digest(p["settings"])
    raw = schedule(root, p, hitches, house_stalls, extra_us)
    proof.atomic(root / "run.json", raw)
    status = dict(complete=True, profileLock=lock, gameExit=0, recorderExit=0, probeExit=0 if mode == "visual" else None)
    proof.atomic(root / "launch.json", cmp.launch_record(p, raw, status))
    proof.atomic(root / "effective.json", p["settings"])
    logs(root, p, raw["capture_start_qpc_ns"], raw["capture_end_qpc_ns"])
    for stream in ("stdout", "stderr"):
        (root / (stream + ".log")).write_text("fixture\n")
    names = cmp.RAW.copy()
    if mode in ("scored", "visual"):
        names["collection"] = "collection.json"
        proof.atomic(root / names["collection"], status)
    if mode == "visual":
        captures(root, p, raw)
        names["manifest"] = "visuals/manifest.json"
    refs = [proof.reference(root, name, key) for key, name in names.items()]
    doc = proof.envelope("run", p, refs, revision=REV)
    doc.update(id=uid(n), createdUtc=stamp(851))
    rehash(root, doc)
    return root


def captures(root, p, raw):
    from PIL import Image
    folder = root / "visuals"
    folder.mkdir()
    width, height = p["settings"]["width"], p["settings"]["height"]
    clip = root.parent / f"test-{width}x{height}.mp4"
    if not clip.exists():
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"testsrc2=s={width}x{height}:r=10",
                        "-t", "5", "-c:v", "libx264", "-preset", "ultrafast", str(clip)], check=True)
    m = dict(complete=True, errors=[], captures=[], clips=[], runId=p["runId"], pid=p["pid"],
             schedule=p["passes"], passes=[x["index"] for x in p["passes"]],
             processStartUtc=p["processStartUtc"])
    for x in raw["passes"]:
        index, start = x["index"], x["capture_start_qpc_ns"]
        for video, offsets in enumerate(review.offsets(x["requested_seconds"])):
            for off in offsets:
                name = f"p{index:02d}_" + ("clip_" if video else "") + f"t{off:03d}s." + ("mp4" if video else "png")
                path = folder / name
                meta = {"pass": index, "file": name, "width": width, "height": height,
                        "offset_s": off, "flight_qpc_ns": start, "actual_elapsed_s": off}
                if video:
                    shutil.copyfile(clip, path)
                    meta.update(expected_frames=50, frames=50, fps=10, seconds=5, encoder="libx264",
                                source_size=[width, height], frame_times_s=[off + n / 10 for n in range(50)],
                                frame_qpc_ns=[start + off * 10**9 + n * 10**8 for n in range(50)])
                    m["clips"].append(meta)
                else:
                    image = Image.new("RGB", (width, height), "gray")
                    image.paste("red", (0, 0, off, 50))
                    image.save(path)
                    meta.update(qpc_ns=start + off * 10**9)
                    m["captures"].append(meta)
                meta.update(bytes=path.stat().st_size, sha256=proof.sha(path))
    proof.atomic(folder / "manifest.json", m)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    args.root.mkdir(parents=True, exist_ok=False)
    with synthetic():
        for n, mode in enumerate(("prime", "restart", "prepare", "localWarm"), 1):
            run(args.root / mode, n, "local", mode)
        run(args.root / "A", 5)
        run(args.root / "B", 6, "B")
        proof.atomic(args.root / "package.json", package(args.root / "pkg-a"))
