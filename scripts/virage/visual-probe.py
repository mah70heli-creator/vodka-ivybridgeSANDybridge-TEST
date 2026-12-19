"""Background-capable visual keyframe capture probe for VIrage runs.

Watches `scenario.jsonl` inside a live VIrage run directory and captures matched
PNG keyframes and optional H.264 clips at deterministic elapsed offsets after each pass's `flight` start
event using Win32 PrintWindow(PW_RENDERFULLCONTENT) (works even when the game
window is in the background; never steals focus or sends input).

Run ONLY for dedicated visual-regression captures (never during scored FPS runs).
"""

from __future__ import annotations

import argparse
import importlib
import os
import ctypes
from ctypes import wintypes
from decimal import Decimal
import json
import math
import re
import shutil
import subprocess
from concurrent.futures import ThreadPoolExecutor
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "evidence"), str(HERE)]
import proof
import review
import telemetry


def load_media():
    global Image, np
    from PIL import Image
    import numpy as np


PW_CLIENTONLY = 0x00000001
PW_RENDERFULLCONTENT = 0x00000002
DIB_RGB_COLORS = 0
BI_RGB = 0


class RECT(ctypes.Structure):
    _fields_ = [
        ("left", wintypes.LONG),
        ("top", wintypes.LONG),
        ("right", wintypes.LONG),
        ("bottom", wintypes.LONG),
    ]


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [
        ("bmiHeader", BITMAPINFOHEADER),
        ("bmiColors", wintypes.DWORD * 3),
    ]


def load_windows():
    global user32, gdi32, kernel32
    load_media()
    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    kernel32 = ctypes.windll.kernel32

    # GDI returns pointer-sized handles. ctypes otherwise assumes 32-bit integers.
    user32.GetDC.restype = wintypes.HDC
    user32.GetDC.argtypes = [wintypes.HWND]
    user32.ReleaseDC.argtypes = [wintypes.HWND, wintypes.HDC]
    user32.PrintWindow.argtypes = [wintypes.HWND, wintypes.HDC, wintypes.UINT]
    gdi32.CreateCompatibleDC.restype = wintypes.HDC
    gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
    gdi32.CreateCompatibleBitmap.restype = wintypes.HBITMAP
    gdi32.CreateCompatibleBitmap.argtypes = [wintypes.HDC, ctypes.c_int, ctypes.c_int]
    gdi32.SelectObject.restype = wintypes.HGDIOBJ
    gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
    gdi32.GetDIBits.argtypes = [wintypes.HDC, wintypes.HBITMAP, wintypes.UINT, wintypes.UINT,
                               ctypes.c_void_p, ctypes.POINTER(BITMAPINFO), wintypes.UINT]
    gdi32.DeleteObject.argtypes = [wintypes.HGDIOBJ]
    gdi32.DeleteDC.argtypes = [wintypes.HDC]


    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user32.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(RECT)]
    user32.SetProcessDPIAware()


def qpc_ns() -> int:
    freq = ctypes.c_int64()
    counter = ctypes.c_int64()
    kernel32.QueryPerformanceFrequency(ctypes.byref(freq))
    kernel32.QueryPerformanceCounter(ctypes.byref(counter))
    return (counter.value * 1_000_000_000) // freq.value


def find_game_window(identity) -> int | None:
    """Find the largest visible top-level window owned by the observed recorder child."""
    best_hwnd = None
    best_area = 0

    EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def cb(hwnd, _lparam):
        nonlocal best_hwnd, best_area
        if not user32.IsWindowVisible(hwnd):
            return True
        rect = RECT()
        if not user32.GetClientRect(hwnd, ctypes.byref(rect)):
            return True
        w = rect.right - rect.left
        h = rect.bottom - rect.top
        if w < 320 or h < 200:
            return True
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value != identity["pid"]:
            return True
        hproc = kernel32.OpenProcess(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not hproc:
            return True
        try:
            times = [wintypes.FILETIME() for _ in range(4)]
            if kernel32.GetProcessTimes(hproc, *map(ctypes.byref, times)):
                created = times[0].dwLowDateTime | (times[0].dwHighDateTime << 32)
                if created == identity["fileTime"] and w * h > best_area:
                    best_area = w * h
                    best_hwnd = hwnd
        finally:
            kernel32.CloseHandle(hproc)
        return True

    user32.EnumWindows(EnumWindowsProc(cb), 0)
    return best_hwnd


def capture_window(hwnd: int) -> Image.Image | None:
    rect = RECT()
    if not user32.GetClientRect(hwnd, ctypes.byref(rect)):
        return None
    w = rect.right - rect.left
    h = rect.bottom - rect.top
    if w < 320 or h < 200:
        return None

    hwnd_dc = user32.GetDC(hwnd)
    if not hwnd_dc:
        return None
    mem_dc = gdi32.CreateCompatibleDC(hwnd_dc)
    bmp = gdi32.CreateCompatibleBitmap(hwnd_dc, w, h)
    old_obj = gdi32.SelectObject(mem_dc, bmp) if mem_dc and bmp else None
    try:
        if not old_obj:
            return None
        ok = user32.PrintWindow(hwnd, mem_dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT)
        if not ok:
            ok = user32.PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT)
        if not ok:
            return None

        bmi = BITMAPINFO()
        bmi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
        bmi.bmiHeader.biWidth = w
        bmi.bmiHeader.biHeight = -h  # top-down DIB
        bmi.bmiHeader.biPlanes = 1
        bmi.bmiHeader.biBitCount = 32
        bmi.bmiHeader.biCompression = BI_RGB

        buf = ctypes.create_string_buffer(w * h * 4)
        gdi32.SelectObject(mem_dc, old_obj)
        old_obj = None
        lines = gdi32.GetDIBits(mem_dc, bmp, 0, h, buf, ctypes.byref(bmi), DIB_RGB_COLORS)
        if lines != h:
            return None

        return Image.frombytes("RGB", (w, h), buf, "raw", "BGRX")
    finally:
        if old_obj:
            gdi32.SelectObject(mem_dc, old_obj)
        gdi32.DeleteObject(bmp)
        gdi32.DeleteDC(mem_dc)
        user32.ReleaseDC(hwnd, hwnd_dc)


def find_ffmpeg(explicit):
    path = shutil.which(explicit or "ffmpeg")
    if not path:
        raise ValueError("FFmpeg not found, provide --ffmpeg")
    return path


def parse_offsets(value):
    offsets = sorted(float(x) for x in value.split(","))
    if len(set(offsets)) != len(offsets) or any(not math.isfinite(t) or t < 0 for t in offsets):
        raise ValueError("offsets must be unique, finite and nonnegative")
    return [abs(t) for t in offsets]


def file_name(index, offset, video=False):
    whole, _, fraction = format(Decimal(str(offset)), "f").partition(".")
    seconds = whole.zfill(3)
    if fraction.rstrip("0"):
        seconds += "." + fraction.rstrip("0")
    return f"p{index:02d}_clip_t{seconds}s.mp4" if video else f"p{index:02d}_t{seconds}s.png"


class TemporalStats:
    """Absolute RGB change in block means, in 8-bit levels before compression."""

    def __init__(self):
        self.previous = None
        self.pending = []
        self.deltas = []
        self.spikes = []

    def add(self, frame):
        blocks = np.asarray(frame.reduce(16), dtype=np.float32)
        if self.previous is not None:
            delta = np.abs(blocks - self.previous).mean(axis=2)
            self.deltas.append(delta)
            index = len(self.deltas)  # zero-based frame index
            # A local jump must stand out from global motion or a lighting cut.
            jump = (delta >= 48) & (delta >= np.median(delta) + 32)
            if jump.mean() <= 0.25 and jump.any():
                self.pending.append((index, self.previous, jump))
            remaining = []
            for onset, before, mask in self.pending:
                if onset == index:
                    remaining.append((onset, before, mask))
                    continue
                returned = mask & (np.abs(blocks - before).mean(axis=2) <= 12)
                if returned.any():
                    y, x = np.unravel_index(np.argmax(returned), mask.shape)
                    self.spikes.append({"frame": onset, "reverted_at": index,
                                        "x": int(x * 16), "y": int(y * 16)})
                elif index - onset < 3:
                    remaining.append((onset, before, mask))
            self.pending = remaining
        self.previous = blocks

    def summary(self):
        values = np.asarray(self.deltas) if self.deltas else np.zeros(1)
        return {"max_temporal_blk16": round(float(values.max()), 2),
                "p99_temporal_blk16": round(float(np.percentile(values, 99)), 2),
                "flicker_spike_frames": len(self.spikes), "spikes": self.spikes}


class Clip:
    """Stream one clip. No intermediate frames or audio are written to disk."""

    def __init__(self, dest, ffmpeg, fps, size):
        self.dest = dest
        self.size = size
        self.stats = TemporalStats()
        self.times = []
        self.stamps = []
        self.process = subprocess.Popen([
            ffmpeg, "-hide_banner", "-loglevel", "error", "-nostdin", "-y",
            "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{size[0]}x{size[1]}",
            "-r", str(fps), "-i", "-", "-c:v", "libx264", "-preset", "veryfast",
            "-crf", "22", "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(dest)
        ], stdin=subprocess.PIPE, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))

    def add(self, frame, elapsed, stamp=None):
        self.stamps.append(stamp)
        if frame.size != self.size:
            frame = frame.resize(self.size, Image.Resampling.BILINEAR)
        self.stats.add(frame)
        self.process.stdin.write(frame.tobytes())
        self.times.append(round(elapsed, 4))

    def finish(self):
        try:
            self.process.stdin.close()
        finally:
            try:
                rc = self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                raise RuntimeError("FFmpeg finalize timed out")
        if rc:
            raise RuntimeError(f"FFmpeg exited with code {rc}")
        return {"width": self.size[0], "height": self.size[1], "frames": len(self.times),
                "bytes": self.dest.stat().st_size, "sha256": proof.sha(self.dest),
                "encoder": "libx264", "source_size": list(self.size), "frame_qpc_ns": self.stamps,
                "actual_elapsed_s": self.times[0], "frame_times_s": self.times,
                **self.stats.summary()}


def save_png(frame, path, meta):
    luma = float(np.asarray(frame.convert("L")).mean())
    proof.require(luma > 2 and len(set(frame.convert("L").getextrema())) == 2, "blank PNG")
    frame.save(path, compress_level=2)
    return {**meta, "sha256": proof.sha(path), "bytes": path.stat().st_size, "width": frame.width, "height": frame.height,
            "luma_mean": round(luma, 2), "blank": luma < 2.0}


def run_finished(run):
    try:
        status = json.loads((run / "run.json").read_text(encoding="utf-8"))
        return status.get("status") in ("complete", "contaminated", "failed", "cancelled")
    except (FileNotFoundError, json.JSONDecodeError):
        return False


def watch_run(parent, timeout):
    proof.atomic(parent / "ready.json", {"ready": True})
    end = time.monotonic() + min(timeout, 180)
    while time.monotonic() < end:
        runs = list(parent.glob("????????T??????Z-????????"))
        proof.require(len(runs) <= 1, "ambiguous recording")
        identity = parent / "process.json"
        if runs and identity.is_file():
            return proof.plain(runs[0]), proof.read(identity)
        time.sleep(0.1)
    raise RuntimeError("timed out waiting for recorder identity")


def events(path, cursor):
    if not path.exists():
        return
    with path.open("rb") as stream:
        stream.seek(cursor)
        for line in stream:
            if not line.endswith(b"\n"):
                break  # retry a partially written JSON event on the next poll
            yield stream.tell(), proof.loads(line)


def run_probe(args):
    deadline = time.monotonic() + args.timeout
    run, identity = watch_run(args.run_dir, args.timeout)
    cmp = importlib.import_module("compare-virage-runs")
    schedule = cmp.schedule(args.track)
    out = run / "visuals"
    out.mkdir()
    manifest = {"schedule": schedule, "runId": run.name, "pid": identity["pid"],
                "processStartUtc": identity["processStartUtc"],
                "captures": [], "clips": [], "complete": False, "errors": []}
    errors = manifest["errors"]

    def publish():
        proof.atomic(out / "manifest.json", manifest)

    publish()
    frame_count = round(args.clip_seconds * args.clip_fps)
    cursor = index = 0
    start = None
    pending = []
    videos = {}
    jobs = []
    done = finished = False
    flight_ns = None
    hwnd = None
    last_status = 0
    passes = set()

    def close_clip(offset):
        clip = videos.pop(offset)
        name = file_name(index, offset, True)
        if not clip:
            errors.append(f"missing {name}")
            return
        try:
            info = clip.finish()
            manifest["clips"].append({"file": name, "pass": index, "offset_s": offset,
                                      "fps": args.clip_fps, "seconds": args.clip_seconds,
                                      "expected_frames": frame_count, "flight_qpc_ns": flight_ns, **info})
            if info["frames"] != frame_count:
                errors.append(f"incomplete {name} ({info['frames']}/{frame_count} frames)")
        except (OSError, RuntimeError) as exc:
            errors.append(f"{name}: {exc}")
        publish()

    def end_pass():
        nonlocal start
        for offset in list(videos):
            close_clip(offset)
        for offset in pending:
            errors.append(f"missing {file_name(index, offset)}")
        pending.clear()
        start = None

    with ThreadPoolExecutor(max_workers=1) as writer:
        try:
            while not done and time.monotonic() < deadline:
                for cursor, ev in events(run / "scenario.jsonl", cursor):
                    kind = ev.get("event") or ev.get("kind")
                    name = ev.get("name")
                    if kind == "pass":
                        end_pass()
                        index = int(name)
                        proof.require(index == len(passes) + 1 and index <= len(schedule), "pass order")
                    elif (kind, name) == ("phase", "flight"):
                        proof.require(index > 0 and index not in passes, "missing or duplicate flight")
                        passes.add(index)
                        flight_ns = cmp.ns(ev)
                        start = flight_ns / 1e9
                        pending, clips = review.offsets(schedule[index - 1]["seconds"])
                        videos = dict.fromkeys(clips)
                    elif (kind, name) == ("finish", "flyover"):
                        end_pass()
                    elif (kind, name) == ("finish", "session") or kind == "error":
                        if kind == "error":
                            errors.append(f"scenario error: {name}")
                        finished = kind == "finish"
                        done = True
                        break

                while jobs and jobs[0].done():
                    manifest["captures"].append(jobs.pop(0).result())
                    publish()
                if not done and time.monotonic() - last_status > 0.5:
                    last_status = time.monotonic()
                    done = run_finished(run)
                if done:
                    break
                if start is None or not (videos or pending):
                    time.sleep(0.05)
                    continue
                due = {t: t + (len(c.times) / args.clip_fps if c else 0) for t, c in videos.items()}
                elapsed = (qpc_ns() - flight_ns) / 1e9
                delay = min([*pending, *due.values()]) - elapsed
                if delay > 0:
                    time.sleep(min(delay, 0.05))
                    continue
                hwnd = find_game_window(identity)
                stamp = qpc_ns()
                elapsed = (stamp - flight_ns) / 1e9
                frame = capture_window(hwnd) if hwnd else None
                if frame is None:
                    hwnd = None
                    time.sleep(0.03)
                    continue
                if pending and elapsed >= pending[0]:
                    offset = pending.pop(0)
                    proof.require(elapsed - offset <= 0.1, "late PNG")
                    name = file_name(index, offset)
                    meta = {"pass": index, "offset_s": offset, "actual_elapsed_s": round(elapsed, 4),
                            "qpc_ns": stamp, "flight_qpc_ns": flight_ns, "file": name}
                    jobs.append(writer.submit(save_png, frame, out / name, meta))
                for offset, target in due.items():
                    if elapsed < target:
                        continue
                    if elapsed >= offset + args.clip_seconds:
                        close_clip(offset)
                        continue
                    if videos[offset] is None:
                        size = args.clip_scale or tuple(d - d % 2 for d in frame.size)
                        videos[offset] = Clip(out / file_name(index, offset, True),
                                              args.ffmpeg, args.clip_fps, size)
                    clip = videos[offset]
                    proof.require(frame.size == clip.size and elapsed - target <= 1 / args.clip_fps
                                  and (not clip.stamps or stamp - clip.stamps[-1] >= 50_000_000), "clip drift")
                    clip.add(frame, elapsed, stamp)
                    if len(clip.times) == frame_count:
                        close_clip(offset)
        except Exception as exc:
            errors.append(str(exc))
        finally:
            end_pass()
            for job in jobs:
                try:
                    manifest["captures"].append(job.result())
                except Exception as exc:
                    errors.append(str(exc))
    report = run / "run.json"
    if report.is_file():
        try:
            count = len(json.loads(report.read_text(encoding="utf-8")).get("passes", []))
            if count and passes != set(range(1, count + 1)):
                errors.append(f"expected {count} flights, observed passes {sorted(passes)}")
        except json.JSONDecodeError:
            errors.append("invalid run.json")
    if not finished or len(passes) != len(schedule):
        errors.append("timeout or no flight events")
    manifest["passes"] = sorted(passes)
    manifest["complete"] = not errors
    publish()
    print(f"visual-probe: saved {len(manifest['captures'])} keyframes and "
          f"{len(manifest['clips'])} clips in {out}", file=sys.stderr)
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))



def verify_suite(suite, virage):
    cmp = importlib.import_module("compare-virage-runs")
    tools = cmp.LOCK["tools"]
    for name, expected in tools.items():
        proof.require(proof.sha(proof.local(virage, name)) == expected, "unverified recorder " + name)
    tracks = cmp.LOCK["tracks"]
    proof.require(len(tracks) == 5 and {p.stem for p in (suite / "tracks").glob("*.toml")} == tracks.keys(),
                  "expected exactly five presets")
    sys.path.insert(0, str(virage))
    try:
        from virage.record import pass_report
        from virage.track_config import read_track
        for name, expected in tracks.items():
            path = proof.local(suite, f"tracks/{name}.toml")
            proof.require(proof.sha(path) == expected["sourceSha256"], "preset hash " + name)
            passes = read_track(path)
            proof.require(passes[0].track_sha256 == expected["sha256"] and
                          [cmp.identity(pass_report(i, p)) for i, p in enumerate(passes, 1)] == expected["passes"],
                          "expanded track " + name)
    finally:
        sys.path.pop(0)


def tree_hash(path):
    entries = sorted((f.relative_to(path).as_posix(), proof.sha(f)) for f in proof.tree(path))
    proof.require(entries, f"empty inventory {path}")
    return proof.digest(entries)


def preflight(args):
    cmp = importlib.import_module("compare-virage-runs")
    verify_suite(args.suite, args.virage)
    pkg = proof.read(args.inventory)
    proof.verify_package(pkg, args.executable.parent)
    proof.require(args.executable.name == "vodka.exe" and
                  not any(x.lower().endswith("-60fps-play") for x in args.executable.resolve().parts),
                  "stage a clean private package")
    for f in pkg["files"]:
        proof.require(not re.search(r"(?i)(^|/)(mods|plugins)/|\.(asi|dll|exe)$", f["path"])
                      or f["role"] == "executable", "unexpected package module")
    proof.require(not any(part.lower().endswith("-60fps-play") for part in args.runtime.resolve().parts),
                  "stage private runtimes")
    proof.require(args.runtime_sha256 == tree_hash(args.runtime), "runtime inventory")
    proof.require(not any(x.suffix.lower() == ".asi" or "mods" in x.parts or "plugins" in x.parts
                          for x in proof.tree(args.runtime)), "runtime plugins")
    proof.require((args.settings / "settings.ini").is_file() or (args.settings / "storage/settings").exists(),
                  "missing title settings")
    lock = proof.read(args.profile)
    proof.profile_settings(lock)
    return dict(package=pkg, profileLock=lock, cacheSeedSha256=tree_hash(args.cache), settingsSeed=tree_hash(args.settings),
                gameSha256=proof.sha(proof.plain(args.game)),
                toolset=dict(recorderSha256=proof.digest(cmp.LOCK["tools"]), runtimeSha256=args.runtime_sha256,
                             policySha256=proof.sha(cmp.POLICY)))


def seal(args, snapshot, root, started, identity, status):
    cmp = importlib.import_module("compare-virage-runs")
    raw = proof.read(proof.local(root, "run.json"))
    proof.require(raw["id"] == root.name and raw["track"]["name"] == args.track, "session identity")
    names = cmp.RAW.copy()
    for stream in ("stdout", "stderr"):
        shutil.copyfile(args.parent / names[stream], root / names[stream])
    if "port_log" in raw["launch"]:
        names["port"] = raw["launch"]["port_log"]
    if args.visual:
        names["manifest"] = "visuals/manifest.json"
    log_refs = [proof.reference(root, name, role) for role, name in names.items()
                if role in ("stdout", "stderr", "victory", "port")]
    rows = telemetry.records(root, log_refs)
    effective = rows[0]["settings"]
    status["profileLock"] = snapshot["profileLock"]
    proof.check_profile(snapshot["profileLock"], effective, "rain" if args.track == "vodka-rain-gate" else None)
    p = dict(runId=root.name, pid=identity["pid"], processStartUtc=identity["processStartUtc"],
             role=args.role, mode="visual" if args.visual else "scored", startedUtc=started,
             endedUtc=proof.now(), exitCode=status["gameExit"], cacheInstanceId=args.parent.name,
             settings=effective, settingsSha256=proof.digest(effective), track=raw["track"],
             passes=cmp.schedule(args.track), package=snapshot["package"], toolset=snapshot["toolset"],
             cacheSeedSha256=snapshot["cacheSeedSha256"],
             telemetry=dict(startQpcNs=raw["capture_start_qpc_ns"], endQpcNs=raw["capture_end_qpc_ns"],
                            samples=sum(x["event"] == "sample" for x in rows), logSha256=proof.sha(root / "victory.log")))
    proof.atomic(root / "launch.json", cmp.launch_record(p, raw, status))
    names["collection"] = "collection.json"
    proof.atomic(root / names["collection"], status)
    proof.atomic(root / "effective.json", effective)
    refs = [proof.reference(root, name, key) for key, name in names.items()]
    doc = proof.validate(proof.envelope("run", p, refs, __file__), root)
    telemetry.parse(root, doc)
    evidence = root / "evidence.json"
    proof.atomic(evidence, doc)
    try:
        run = cmp.Run(root, p["mode"])
        proof.require(not run.errors, str(run.errors))
        if args.visual:
            review.media(run)
    except Exception:
        evidence.replace(root / "rejected.json")
        raise


def idle():
    subprocess.run(["powershell.exe", "-NoProfile", "-Command",
                    "if (Get-Process 'vodka*','larp*' -ErrorAction SilentlyContinue) { exit 2 }"], check=True)


def observe(recorder, exe):
    # The parent is our recorder. Never locate a session by executable name alone.
    script = (f"$p = Get-CimInstance Win32_Process -Filter 'ParentProcessId={recorder.pid}' | "
              "Where-Object { $_.ExecutablePath -eq $env:VODKA_OBSERVED_EXE }; "
              "if (@($p).Count -eq 1) { $t = (Get-Process -Id $p.ProcessId).StartTime.ToUniversalTime(); "
              "[pscustomobject]@{pid=$p.ProcessId; fileTime=$t.ToFileTimeUtc(); "
              "processStartUtc=$t.ToString('o')} | ConvertTo-Json -Compress }")
    end = time.monotonic() + 150
    while recorder.poll() is None and time.monotonic() < end:
        data = subprocess.check_output(["powershell.exe", "-NoProfile", "-Command", script],
                                       env=dict(os.environ, VODKA_OBSERVED_EXE=str(exe.resolve())), timeout=15)
        if data.strip():
            return proof.loads(data)
        time.sleep(0.4)
    raise ValueError("missing recorder child identity")


def collect(args):
    idle()
    snapshot = preflight(args)
    cmp = importlib.import_module("compare-virage-runs")
    proof.require(args.track in cmp.LOCK["tracks"] and (args.visual or args.track in
                  ("vodka-gate", "vodka-rain-gate")), "unknown or visual-only track")
    parent = args.parent
    proof.require(parent.resolve().drive.upper() == "F:" and args.settings.name.lower() not in ("mods", "cache"),
                  "unsafe private collection directory")
    for source in (args.cache, args.settings, args.executable.parent, args.runtime, args.game.parent):
        proof.require(not parent.resolve().is_relative_to(source.resolve()), "overlapping input")
    idle()
    parent.mkdir(parents=True)
    proof.atomic(parent / "inputs.json", snapshot)
    cache, settings, mods = parent / "cache", parent / args.settings.name, parent / "mods"
    probe = recorder = None
    status = dict(complete=False, gameExit=None, recorderExit=None, probeExit=None)
    try:
        mods.mkdir()
        shutil.copytree(args.cache, cache)
        shutil.copytree(args.settings, settings)
        proof.require(tree_hash(cache) == snapshot["cacheSeedSha256"] and
                      tree_hash(settings) == snapshot["settingsSeed"], "seed copy drift")
        allowed = ("SYSTEMROOT WINDIR COMSPEC SYSTEMDRIVE USERPROFILE APPDATA LOCALAPPDATA TEMP TMP "
                   "PROGRAMDATA PROGRAMFILES PROGRAMFILES(X86) PROCESSOR_ARCHITECTURE NUMBER_OF_PROCESSORS "
                   "USERNAME COMPUTERNAME PATHEXT").split()
        env = {key: os.environ[key] for key in allowed if key in os.environ}
        system = Path(os.environ["SYSTEMROOT"]) / "System32"
        env.update(PATH=os.pathsep.join(map(str, (system, system / "WindowsPowerShell/v1.0", Path(sys.executable).parent))),
                   TEMP=str(parent), TMP=str(parent), VIRAGE_BOOT_WAIT_MS="1000", LARP_MODS_DIR=str(mods),
                   LARP_DLSS_PATH=str(args.runtime), LARP_SHADER_REPLACE=str(args.executable.parent / "shader-replace"))
        env.update(proof.profile_env(snapshot["profileLock"]), LARP_EVIDENCE_INVENTORY=str(args.inventory.resolve()))
        if args.visual:
            probe = subprocess.Popen([sys.executable, "-I", "-B", __file__, "probe", "--parent", str(parent),
                                      "--track", args.track], creationflags=subprocess.CREATE_NO_WINDOW)
            deadline = time.monotonic() + 30
            while not (parent / "ready.json").exists():
                proof.require(probe.poll() is None and time.monotonic() < deadline, "probe readiness")
                time.sleep(0.1)
        argv = [sys.executable, "-I", "-B", HERE / "record-session.py", args.virage, "--track",
                args.suite / "tracks" / (args.track + ".toml"), "--executable", args.executable, "--game", args.game,
                "--tools", args.virage / "local/tools", "--runs", parent, "--mods-dir", mods,
                "--env-prefix", "LARP_", "--max-background-cpu", "20", "--max-background-gpu", "25",
                "--cache", cache, "--title-settings", settings]
        idle()
        started = proof.now()
        with (parent / "stdout.log").open("xb") as out, (parent / "stderr.log").open("xb") as err:
            recorder = subprocess.Popen(argv, cwd=args.virage, env=env, stdout=out, stderr=err)
            identity = observe(recorder, args.executable)
            proof.atomic(parent / "process.json", identity)
            status["recorderExit"] = recorder.wait()
        if probe:
            status["probeExit"] = probe.wait(timeout=30)
        proof.require(status["recorderExit"] == 0 and (not probe or status["probeExit"] == 0),
                      "recorder or probe failure")
        root, = parent.glob("????????T??????Z-????????")
        exit_record = proof.read(proof.local(root, "game-exit.json"))
        proof.require(exit_record["pid"] == identity["pid"], "wrong game exit")
        status["gameExit"] = exit_record["exitCode"]
        proof.require(preflight(args) == snapshot, "inputs changed")
        seal(args, snapshot, root, started, identity, dict(status, complete=True))
        status["complete"] = True
    except Exception as exc:
        status["reason"] = str(exc)
        raise
    finally:
        if probe and probe.poll() is None:
            probe.kill()
            status["probeExit"] = probe.wait()
        if recorder is None or recorder.poll() is not None:
            for folder in (cache, settings, mods):
                if folder.is_dir() and folder.resolve().parent == parent.resolve():
                    shutil.rmtree(proof.plain(folder))
        proof.atomic(parent / "collection.json", status)
    print(root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    pin = sub.add_parser("runtime-hash")
    pin.add_argument("directory", type=Path)
    for command in ("verify-suite", "collect", "probe"):
        cmd = sub.add_parser(command)
        if command != "probe":
            for key in ("suite", "virage"):
                cmd.add_argument("--" + key, type=Path, required=True)
        if command != "verify-suite":
            cmd.add_argument("--track", required=True)
            cmd.add_argument("--parent", type=Path, required=True)
        if command == "collect":
            for key in ("executable", "game", "cache", "settings", "inventory", "runtime", "profile"):
                cmd.add_argument("--" + key, type=Path, required=True)
            cmd.add_argument("--runtime-sha256", required=True)
            cmd.add_argument("--role", choices=("A", "A2", "B"), required=True)
            cmd.add_argument("--visual", action="store_true")
    args = parser.parse_args()
    try:
        if args.command == "runtime-hash":
            print(tree_hash(args.directory))
        elif args.command == "verify-suite":
            verify_suite(args.suite, args.virage)
        elif args.command == "collect":
            collect(args)
        else:
            load_windows()
            args.run_dir, args.timeout = args.parent, 1500
            args.clip_seconds, args.clip_fps, args.clip_scale = 5, 10, None
            args.ffmpeg = find_ffmpeg(None)
            return run_probe(args)
        return 0
    except Exception as exc:
        print(f"INVALID: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
