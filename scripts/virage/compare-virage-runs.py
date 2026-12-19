"""Validate two sealed VIrage sessions and replay their raw QPC evidence."""
import argparse
import csv
import math
import os
from pathlib import Path
import re
from statistics import median
import sys

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "evidence"), str(HERE)]
import proof
import telemetry
from proof import check, digest, read, require

LOCK = read(HERE / "tracks.lock.json")
POLICY = HERE / "budgets.v1.json"
PHASES = ("flight", "quarter", "half", "three_quarters")
RAW = {"report": "run.json", "presents": "presents.csv", "frames": "frames.csv",
       "scenario": "scenario.jsonl", "launch": "launch.json", "effective": "effective.json",
       "victory": "victory.log", "stdout": "stdout.log", "stderr": "stderr.log"}
FRAME_SOURCE = "virage.dll DXGI Present/Present1 vtable, dominant swap chain"


def route(item):
    return item.get("part", item["name"])


def schedule(track):
    return [dict(index=x["index"], route=route(x), seconds=x["requested_seconds"], identitySha256=digest(x))
            for x in LOCK["tracks"][track]["passes"]]


def identity(entry):
    keys = ("index", "name", "id", "requested_seconds", "part", "part_sha256", "camera_nudge_s")
    return dict({k: entry[k] for k in keys if k in entry}, routeSha256=digest(entry["route"]))


def integer(n):
    require(type(n) is int and n > 0, "positive integer required")
    return n


def ns(event):
    return integer(event["qpc_ticks"]) * 1_000_000_000 // integer(event["qpc_hz"])


def preflight_event(event):
    return event["event"] in ("anchor", "setup", "warmup") or (event["event"], event["name"]) == ("phase", "warmup")


def windows(entry, expected, events, hz):
    require(entry["status"] == "complete" and digest(identity(entry)) == digest(expected), "incomplete or wrong pass")
    require(entry["events"] == events and all(e["qpc_hz"] == hz for e in events), "pass events")
    # VIrage can teleport and warm up before flight. Keep the measured sequence strict.
    first = next((i for i, e in enumerate(events) if not preflight_event(e)), len(events))
    markers = [(x["event"], x["name"], ns(x)) for x in events[first:]]
    require([x[:2] for x in markers] == [("phase", "flight"), ("checkpoint", "quarter"),
            ("checkpoint", "half"), ("checkpoint", "three_quarters"), ("finish", "flyover")],
            "flight/checkpoint/finish")
    start, end = markers[0][2], markers[-1][2]
    seconds = expected["requested_seconds"]
    require((start, end) == (entry["capture_start_qpc_ns"], entry["capture_end_qpc_ns"])
            and abs((end - start) / 1e9 - seconds) <= 1, "duration")
    result = {}
    for i, (a, b) in enumerate(zip(markers, markers[1:]), 1):
        require(abs((b[2] - a[2]) / 1e9 - seconds / 4) <= 1, "phase duration")
        result[f"flight_{i}" if expected["id"].startswith("flyover-") else a[1]] = (a[2], b[2])
    return result


def rows(path, fields):
    with path.open(encoding="ascii", newline="") as stream:
        reader = csv.reader(stream, strict=True)
        require(next(reader, []) == fields.split(), f"bad header {path.name}")
        for row in reader:
            require(len(row) == len(fields.split()) and all(x == x.strip() for x in row), "bad CSV row")
            yield row


def parse_presents(root, hz):
    result = {}
    for tick, frequency, chain, sync, flags in rows(root / "presents.csv",
                                                   "qpc_ticks qpc_hz swap_chain sync_interval flags"):
        require(all(x.isdecimal() for x in (tick, frequency, sync, flags)) and int(frequency) == hz
                and chain and int(tick) > 0, "invalid present")
        stream = result.setdefault(chain, [])
        require(not stream or int(tick) > stream[-1], "nonmonotonic presents")
        stream.append(int(tick))
    require(result, "empty presents")
    return result


def metrics(ticks, hz, seconds):
    values = sorted(ticks)
    count = len(values)
    require(count >= 2 and values[0] > 0, "insufficient intervals")
    def rank(q):
        return values[(q * count - 1) // 1000] * 1000 / hz
    result = dict(samples=count, seconds=seconds, fps=count * hz / sum(values), maximum=rank(1000),
                  p50=rank(500), p95=rank(950), p99=rank(990), p999=rank(999), lowSample=count < 1000)
    for limit in (50, 100):
        n = sum(x * 1000 >= limit * hz for x in values)
        result[f"count{limit}"] = n
        result[f"h{limit}"] = 60 * n / seconds
    return result


def confirm(summary, chain, data):
    require(summary["swap_chain"] == chain and integer(summary["samples"]) == data["samples"], "sample count")
    for key, field in (("fps", "fps_mean"), ("p50", "frametime_p50_ms"),
                       ("p95", "frametime_p95_ms"), ("p99", "frametime_p99_ms")):
        require(type(summary[field]) in (int, float) and math.isclose(summary[field], data[key],
                abs_tol=1e-7, rel_tol=1e-9), "disagreeing recorder " + key)


def measure(run, entry, win):
    start, end = entry["capture_start_qpc_ns"], entry["capture_end_qpc_ns"]
    chain, hz = run.chain, run.hz
    phase_ticks = {name: [] for name in win}
    expected = []
    selected = []
    for key, ticks in run.streams.items():
        within = []
        for tick in ticks:
            stamp = tick * 1_000_000_000 // hz
            if not start <= stamp < end:
                continue
            phase = next(k for k, (a, b) in win.items() if a <= stamp < b)
            elapsed = (stamp - run.origin) / 1e9
            interval = (tick - within[-1]) * 1000 / hz if within else None
            expected.append((tick, key, elapsed, interval, phase))
            within.append(tick)
            if key == chain:
                phase_ticks[phase].append(tick)
        if key == chain:
            selected = within
    require(selected and max(selected[0] / hz - start / 1e9, end / 1e9 - selected[-1] / hz) <= 0.25,
            "uncovered pass edge")
    actual = run.frames.get(entry["index"], [])
    require(len(actual) == len(expected), "frames coverage")
    for row, (tick, key, elapsed, interval, phase) in zip(actual, sorted(expected)):
        require(row[1:4] == [str(tick), str(hz), key] and row[6] == phase
                and math.isclose(float(row[0]), elapsed, abs_tol=1e-8)
                and (row[4] == "" if interval is None else math.isclose(float(row[4]), interval, abs_tol=1e-8)),
                "frames mismatch")
    summary = entry["summary"]
    require(summary["phases"].keys() == win.keys(), "phase list")
    for key, ticks in phase_ticks.items():
        a, b = win[key]
        confirm(summary["phases"][key], chain, metrics([y - x for x, y in zip(ticks, ticks[1:])],
                                                      hz, (b - a) / 1e9))
    intervals = [y - x for x, y in zip(selected, selected[1:])]
    data = metrics(intervals, hz, (end - start) / 1e9)
    confirm(summary, chain, data)
    samples = [x for x in run.samples if start <= x["qpcNs"] < end]
    require(samples, "pool coverage")
    for name, key in (("rt", "RayTracing"), ("bind", "Bind")):
        values = [s[key] for s in samples]
        data[name + "Peak"], data[name + "Median"] = max(values), median(values)
    data["descriptor"] = max(100 * s["used"] / s["capacity"] for s in samples)
    data["cardRefused"] = max(s["card_refused"] for s in samples)
    data["pressure"] = max(s["pressure"] for s in samples)
    return data, intervals


class Run:
    def __init__(self, root, mode="scored"):
        self.root = root = proof.plain(Path(root)).resolve(strict=True)
        self.file = proof.local(root, "evidence.json")
        self.doc = proof.validate(read(self.file), root, "run")
        self.p = p = self.doc["payload"]
        require(p["mode"] == mode and p["role"] in ("A", "A2", "B"), "mode/role")
        refs = {x["role"]: x["path"] for x in self.doc["artifacts"]}
        require(len(refs) == len(self.doc["artifacts"]) and RAW.items() <= refs.items(), "required artifacts")
        self.raw = raw = read(root / "run.json")
        self.track = name = p["track"]["name"]
        pin = LOCK["tracks"][name]
        require(mode != "scored" or name in ("vodka-gate", "vodka-rain-gate"), "unscored preset")
        require(raw["schema"] == 2 and raw["id"] == p["runId"] and raw["track"] == p["track"]
                and raw["track"]["sha256"] == pin["sha256"] and schedule(name) == p["passes"], "track or run ID")
        require(p["toolset"]["policySha256"] == proof.sha(POLICY)
                and p["toolset"]["recorderSha256"] == digest(LOCK["tools"]), "policy/tool drift")
        build = raw["build"]
        dll = LOCK["tools"]["local/tools/virage.dll"]
        exe = next(f["sha256"] for f in p["package"]["files"] if f["path"] == "vodka.exe")
        require(build["executable_sha256"] == build.get("victory_sha256", exe) == exe
                and build["virage_dll_sha256"] == raw["boot_dll_sha256"] == dll, "build mismatch")
        require(raw["frame_source"] == FRAME_SOURCE and raw["save_mode"] == "direct"
                and raw["limits"] == {"background_cpu_percent": 20, "background_gpu_engine_percent": 25},
                "instrumentation")
        proof.schema(raw["title_settings_sha256"], "sha256")
        launch = raw["launch"]
        env = ["LARP_RAIN_FIX", "LARP_WEATHER"] if name == "vodka-rain-gate" else []
        require(launch["environment_keys"] == env and all(launch[k] == [] for k in ("args", "victory_args", "title_args"))
                and launch["mods_dir"]["present"] == [] and launch["mods_dir"]["added"] == ["virage.dll"]
                and launch["inject"] is False and launch["env_prefix"] == ["LARP_"]
                and launch["launcher"] == "victory" and launch["subcommand"] == "run"
                and launch["load_dlls_env"] == ["VICTORY_LOAD_DLLS", "KELVAROQ_LOAD_DLLS"]
                and not any(raw.get(k) for k in ("diagnostic", "wpr", "overload", "trace", "capture",
                                                  "exit_code", "recorder_exit", "game_exit")),
                "contaminated launch")
        collection = root / "collection.json"
        has_collection = collection.exists() or collection.is_symlink()
        require(set(refs) == set(RAW) | ({"collection"} if has_collection else set())
                | ({"port"} if "port_log" in launch else set())
                | ({"manifest"} if mode == "visual" else set()), "undeclared or missing artifacts")
        if "port_log" in launch:
            require(refs.get("port") == launch["port_log"], "port log")
        if mode == "scored":
            require("manifest" not in refs and not (root / "visuals").exists()
                    and not any(root.glob("*.etl")), "capture in scoring")
        else:
            require(refs.get("manifest") == "visuals/manifest.json", "missing capture manifest")
        snapshot = read(root / "launch.json")
        if has_collection:
            require(refs["collection"] == collection.name, "collection path")
            status = read(collection)
            require(status["complete"] is True and not status.get("reason"), "incomplete collection")
        else:
            status = snapshot  # Older seals carry exits only in launch.json.
        proof.check_profile(status["profileLock"], p["settings"], "rain" if name == "vodka-rain-gate" else None)
        require(digest(snapshot) == digest(launch_record(p, raw, status))
                and digest(read(root / "effective.json")) == p["settingsSha256"],
                "launch binding")
        require(re.search(r"\bRTX\b|\bRX [6-9]\d{3}\b", p["settings"]["adapter"], re.I)
                and p["settings"]["vramMB"] >= 7500, "unsupported adapter or VRAM")
        self.samples = telemetry.parse(root, self.doc)
        self.events = events = [proof.loads(line) for line in (root / "scenario.jsonl").read_bytes().splitlines()]
        require(events and raw["scenario"]["events"] == events and all(ns(a) < ns(b)
                for a, b in zip(events, events[1:])) and not any(e["event"] == "error" for e in events), "event stream")
        require(sum((e["event"], e["name"]) == ("finish", "session") for e in events) <= 1,
                "duplicate session finish")
        self.hz = integer(events[0]["qpc_hz"])
        require(all(e["qpc_hz"] == self.hz for e in events), "event clock drift")
        self.origin = raw["capture_start_qpc_ns"]
        require(p["telemetry"]["startQpcNs"] == self.origin and
                p["telemetry"]["endQpcNs"] == raw["capture_end_qpc_ns"], "telemetry window")
        self.streams = parse_presents(root, self.hz)
        self.chain = raw["summary"]["swap_chain"]
        require(self.chain in self.streams and self.chain, "selected chain")
        self.frames = {}
        for row in rows(root / "frames.csv", "elapsed_seconds qpc_ticks qpc_hz swap_chain frametime_ms pass phase"):
            self.frames.setdefault(integer(int(row[5])), []).append(row)
        self.provenance = (self.doc["id"], p["runId"], (p["pid"], proof.timestamp(p["processStartUtc"])),
                           p["cacheInstanceId"], digest(self.streams[self.chain]), digest([ns(e) for e in events]))
        self.subject = dict(runId=p["runId"], evidenceSha256=proof.sha(self.file),
                            payloadSha256=p["package"]["payloadSha256"], settingsSha256=p["settingsSha256"])
        self.data, self.errors = {}, {}
        self.replay(pin["passes"])

    def replay(self, expected):
        raw, events = self.raw, self.events
        offsets = [i for i, x in enumerate(events) if x["event"] == "pass"]
        require(not offsets or all(preflight_event(e) for e in events[:offsets[0]]), "unexpected event before pass")
        session = (events[-1]["event"], events[-1]["name"]) == ("finish", "session")
        offsets.append(len(events) - int(session))
        intervals = []
        previous = 0
        for i, item in enumerate(expected):
            try:
                entry = raw["passes"][i]
                first, last = offsets[i:i + 2]
                require(events[first]["name"] == str(i + 1), "pass order")
                win = windows(entry, item, events[first + 1:last], self.hz)
                require(entry["capture_start_qpc_ns"] > previous and
                        (i or entry["capture_start_qpc_ns"] == self.origin), "overlap or origin")
                previous = entry["capture_end_qpc_ns"]
                if i == len(expected) - 1:
                    require(session and previous == raw["capture_end_qpc_ns"], "session end")
                data, ticks = measure(self, entry, win)
                self.data[i] = data
                intervals.extend(ticks)
            except (KeyError, IndexError, ValueError, TypeError, StopIteration) as exc:
                self.errors[i] = str(exc) or "invalid leg"
        if len(raw["passes"]) != len(expected) or len(offsets) != len(expected) + 1 or (
                set(self.frames) != set(range(1, len(expected) + 1)) or raw["status"] != "complete"
                or any(raw.get(k) for k in ("failure", "reason", "cleanup_errors"))
                or raw["requested_seconds"] != sum(x["requested_seconds"] for x in expected)):
            self.errors[-1] = "session incomplete or cleanup error"
        if not self.errors:
            confirm(raw["summary"], self.chain, metrics(intervals, self.hz, sum(x["seconds"] for x in self.data.values())))
            if "fps_mean_of_passes" in raw["summary"]:
                require(math.isclose(raw["summary"]["fps_mean_of_passes"],
                        sum(x["fps"] for x in self.data.values()) / len(self.data), rel_tol=1e-9), "mean FPS")
            counts = {}
            for group in self.frames.values():
                for row in group:
                    if row[4]:
                        counts[row[3]] = counts.get(row[3], 0) + 1
            require(counts[self.chain] == max(counts.values()), "non-dominant swap chain")


def launch_record(p, raw, status):
    recorder, probe = status["recorderExit"], status["probeExit"]
    require(type(status.get("gameExit")) is int and status["gameExit"] == p["exitCode"] == 0,
            "game exit missing or failed")
    require(type(recorder) is int and recorder == 0, "recorder failure")
    require((type(probe) is int and probe == 0) if p["mode"] == "visual" else probe is None,
            "probe failure or unexpected capture")
    return dict(launch=raw["launch"], profileLock=status["profileLock"], titleSettings=raw["title_settings_sha256"],
                recorderExit=recorder, probeExit=probe, gameExit=status["gameExit"],
                **{k: p[k] for k in ("pid", "processStartUtc", "cacheSeedSha256", "cacheInstanceId",
                                     "toolset", "mode", "package", "runId")})


def distinct(runs):
    for col in zip(*(x.provenance for x in runs)):
        require(len(set(col)) == len(runs), "reused recording provenance")


def match(a, b, same_track=True):
    require(a.p["settings"] == b.p["settings"] and a.p["toolset"] == b.p["toolset"]
            and a.p["cacheSeedSha256"] == b.p["cacheSeedSha256"]
            and a.raw["title_settings_sha256"] == b.raw["title_settings_sha256"]
            and (not same_track or a.track == b.track), "settings, seed or track mismatch")


def delta(base, candidate, policy):
    result = {}
    # Compare counts on the same nominal window. Measured rates retain QPC jitter.
    for limit in (50, 100):
        key = f"count{limit}"
        result[f"h{limit}"] = 60.0 * (candidate[key] - base[key]) / policy["seconds"]
    for key in ("rtPeak", "rtMedian", "bindPeak", "bindMedian"):
        result[key] = candidate[key] - base[key]
    for key in ("p95", "p99", "p999"):
        result[key] = 100 * (candidate[key] - base[key]) / base[key]
    result["fpsDrop"] = 100 * (base["fps"] - candidate["fps"]) / base["fps"]
    result["descriptor"] = candidate["descriptor"]
    require(set(policy) == set(result) | {"seconds"} and all(type(x) in (int, float) and x >= 0
            for x in policy.values()), "invalid budget")
    return result


def artifact(root, path, role):
    return proof.reference(root, path.resolve().relative_to(root).as_posix(), role)


def compare(a_path, b_path, review_path=None, root=None):
    import review
    paths = [Path(a_path), Path(b_path)]
    if root is None:
        root = Path(os.path.commonpath([p.resolve() for p in paths + ([Path(review_path)] if review_path else [])]))
    root = Path(root).resolve()
    checks, refs, diag = [], [], []
    payload = dict(baseline=None, candidate=None, policySha256=proof.sha(POLICY), reviewRef=None,
                   legs=[], headlineDeltas=[])
    runs = []
    if paths[0].resolve() == paths[1].resolve():
        checks.append(check("SELF", "pair", "unverified"))
    for label, path in zip(("baseline", "candidate"), paths):
        try:
            if not path.resolve().is_relative_to(root):
                checks.append(check("LAYOUT", label, "unverified", "run outside declared output root"))
                continue
            x = Run(path)
            refs.append(artifact(root, x.file, label))
            payload[label] = x.subject
            runs.append(x)
            for i, reason in x.errors.items():
                checks.append(check("PARTIAL", f"{label}/{i+1}" if i >= 0 else label, "unverified", reason))
        except Exception as e:
            checks.append(check("TELEMETRY", label, "unverified", str(e)))
    try:
        if len(runs) == 2 and not any(c["id"] == "SELF" for c in checks):
            a, b = runs
            distinct(runs)
            match(a, b)
            require(a.p["role"] == "A" and b.p["role"] in ("A2", "B"), "wrong role")
            if b.p["role"] == "A2":
                require(a.p["package"] == b.p["package"], "false control")
            policy = read(POLICY)
            require(policy["schemaVersion"] == 1 and set(policy["routes"]) == {
                "jason-house", "vice-city-downtown-1", "fast-drive", "rain-day-night"}, "policy routes")
            for i, item in enumerate(a.p["passes"]):
                name = item["route"]
                reasons = [x.errors[i] for x in runs if i in x.errors]
                payload["legs"].append(dict(index=i + 1, route=name, valid=not reasons, reasons=reasons))
                if reasons:
                    continue
                budget = policy["routes"][name]
                require(budget["seconds"] == item["seconds"], "policy duration")
                base, cand = a.data[i], b.data[i]
                if base["descriptor"] > budget["descriptor"]:
                    checks.append(check("DESCRIPTOR", name, "unverified", base["descriptor"], budget["descriptor"]))
                changes = delta(base, cand, budget)
                payload["headlineDeltas"].append(dict(route=name, baseline=base, candidate=cand, delta=changes))
                for key, value in changes.items():
                    checks.append(check(key, name, "fail" if value > budget[key] else "pass", value, budget[key]))
            if review_path and (Path(review_path).exists() or Path(review_path).is_symlink()):
                rp = proof.plain(Path(review_path))
                payload["reviewRef"] = artifact(root, rp, "review")
                refs.append(payload["reviewRef"])
                status = review.validate(rp, runs, sys.modules[__name__])
            else:
                status = "review"
            checks.append(check("VISUAL", "review", status))
    except Exception as exc:
        code = "SELF" if "reused recording" in str(exc) else ("VISUAL" if payload["reviewRef"] else "ASYMMETRIC")
        checks.append(check(code, "pair", "unverified", str(exc)))
    if any(c["status"] == "unverified" for c in checks):
        diag = [dict(diagnosticOnly=True, **d) for d in payload["headlineDeltas"]]
        payload["headlineDeltas"] = []
        # Retain all findings while keeping numerical deltas exclusively in diagnostics.
        for c in checks:
            if c["status"] == "fail" and c["id"] != "VISUAL":
                c["observed"] = "see diagnostics"
        checks = [c for c in checks if c["status"] != "pass" or c["id"] == "VISUAL"]
    unique = {f["path"].casefold(): f for f in refs}
    return proof.report("comparison", payload, checks, unique.values(), diag, tool=__file__)


def revalidate(doc, root):
    import review
    refs = {r["role"]: root / r["path"] for r in doc["artifacts"]}
    if doc["kind"] == "review":
        require(review.replay(doc, root, sys.modules[__name__]) == "pass", "unsigned or failed review")
        return
    result = compare(refs["baseline"].parent, refs["candidate"].parent, refs.get("review"), root)
    require(result["verdict"] == "PASS" and all(result[k] == doc[k] for k in
            ("payload", "checks", "artifacts", "diagnostics")), "comparison replay failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--review", type=Path)
    parser.add_argument("--json-out", type=Path)
    parser.add_argument("--root", type=Path, help="private evidence root (defaults to output parent)")
    args = parser.parse_args()
    try:
        if args.json_out:
            out = args.json_out.resolve()
            require(all(not out.is_relative_to(p.resolve()) for p in (args.baseline, args.candidate))
                    and (not args.review or out != args.review.resolve()), "output overlaps evidence")
        result = compare(args.baseline, args.candidate, args.review,
                         args.root or (args.json_out.parent if args.json_out else None))
        rc = proof.emit(result, args.json_out)
        proof.outcome(result, args.json_out)
        return rc
    except Exception as exc:
        print(f"INVALID: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
