"""Replay exact, process-bound VODKA_EVIDENCE records. Rounded summaries are insufficient."""
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import proof
from proof import require

ZERO = ("dropped_count indirect_count pending making late_work order_violations shader_misses "
        "shader_store_failures made_without no_entry damaged blob_refused write_failed "
        "no_blob_from_host not_kept_no_room pending_writes replacement_refused listing waiting").split()
MEASURE = "present frames draws RayTracing Bind used capacity card_refused pressure disk_loaded".split()
ANSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
ERROR = re.compile(r"\b(?:error|panic(?:ked)?|fatal)\b|DXGI_ERROR_|device (?:lost|removed)|"
                   r"shader replacement (?:interface )?refused|\b[1-9]\d* replacements refused|"
                   r"\border_violations\s*=\s*[1-9]|indirect execution: dropped", re.I)
MARKER = "VODKA_EVIDENCE "


def counter(row, key):
    value = row[key]
    require(type(value) is int and value >= 0, f"invalid counter {key}")
    return value


def records(root, refs):
    rows = {}
    for ref in refs:
        previous = -1
        text = ANSI.sub("", proof.verify(root, ref).read_text(encoding="utf-8-sig"))
        for line in text.splitlines():
            require(not ERROR.search(line), f"runtime failure in {ref['role']}")
            if "cache reuse" in line.lower():
                require(not re.search(r"\b(?:shader_misses|made_without|no_entry|damaged|refused)"
                                      r"\s*=\s*[1-9]", line), "cache failure")
            if MARKER not in line:
                continue
            row = proof.loads(line.split(MARKER, 1)[1])
            qpc = counter(row, "qpcNs")
            require(qpc > previous and (qpc not in rows or proof.canonical(rows[qpc]) == proof.canonical(row)),
                    "duplicate, unordered or contradictory telemetry")
            rows[qpc] = row
            previous = qpc
    require(rows, "missing exact VODKA_EVIDENCE telemetry")
    return [rows[t] for t in sorted(rows)]


def parse(root, doc):
    p = doc["payload"]
    refs = [r for r in doc["artifacts"] if r["role"] in ("stdout", "stderr", "victory", "port")]
    by_role = {r["role"]: r for r in refs}
    require(len(refs) == len(by_role) and {"stdout", "stderr", "victory"} <= by_role.keys(),
            "missing or repeated runtime log")
    require(by_role["victory"]["sha256"] == p["telemetry"]["logSha256"], "log identity")
    rows = records(root, refs)
    started, ended = proof.timestamp(p["processStartUtc"]), proof.timestamp(p["endedUtc"])
    for row in rows:
        proof.schema(row["utc"], "utc")
        proof.schema(row["processStartUtc"], "utc")
        require(started <= proof.timestamp(row["utc"]) <= ended, "sample outside process lifetime")
        require(counter(row, "pid") == p["pid"] and proof.timestamp(row["processStartUtc"]) == started,
                "foreign log")
    start, end = rows[0], rows[-1]
    for a, b in zip(rows, rows[1:]):
        elapsed = (proof.timestamp(b["utc"]) - proof.timestamp(a["utc"])).total_seconds()
        require(elapsed >= 0 and abs(elapsed - (b["qpcNs"] - a["qpcNs"]) / 1e9) <= 0.1,
                "wall clock and QPC disagree")
    require(start["event"] == "effective" and end["event"] == "end"
            and proof.digest(start["settings"]) == p["settingsSha256"]
            and start["payloadSha256"] == p["package"]["payloadSha256"], "effective identity")
    if p["mode"] == "prepare":
        require(counter(end, "pipelines") and counter(end, "translated") and
                all(counter(end, k) == 0 for k in ("write_failed", "replacement_refused", "shader_store_failures")),
                "incomplete preparation")
        return rows
    require({x["event"] for x in rows[1:3]} == {"startup", "render phases"}, "missing readiness checkpoint")
    for checkpoint in rows[1:3]:
        for key in ("replacement_refused", "shader_misses", "shader_store_failures", "order_violations"):
            require(counter(checkpoint, key) == 0, "checkpoint " + key)
    samples = rows[3:-1]
    telemetry = p["telemetry"]
    require(len(samples) == telemetry["samples"] >= 2 and samples[0]["qpcNs"] <= telemetry["startQpcNs"]
            and samples[-1]["qpcNs"] > telemetry["endQpcNs"], "missing telemetry coverage")
    prev = None
    for row in samples:
        require(row["event"] == "sample" and row["settingsSha256"] == p["settingsSha256"],
                "sample settings drift")
        for key in ZERO:
            require(counter(row, key) == 0, "render loss or late work " + key)
        for key in MEASURE:
            counter(row, key)
        require(row["frames"] and row["draws"] and row["capacity"] and row["used"] <= row["capacity"]
                and row["RayTracing"] and row["Bind"], "no render/pool coverage")
        if prev:
            require(0 < row["qpcNs"] - prev["qpcNs"] < 2_000_000_000
                    and row["present"] - prev["present"] == row["frames"]
                    and row["disk_loaded"] >= prev["disk_loaded"], "sample gap, stall or reset")
        prev = row
    return samples


def restart(first, second, package=None):
    pair = []
    for path, mode in ((first, "prime"), (second, "restart")):
        doc = proof.validate(proof.read(path), path.parent, "run")
        p = doc["payload"]
        require(p["mode"] == mode and (package is None or p["package"] == package), "restart package/mode")
        samples = parse(path.parent, doc)
        pair.append((doc, p))
    (a, x), (b, y) = pair
    require(a["id"] != b["id"] and x["runId"] != y["runId"] and x["pid"] != y["pid"]
            and x["telemetry"]["logSha256"] != y["telemetry"]["logSha256"]
            and proof.timestamp(x["endedUtc"]) < proof.timestamp(y["startedUtc"]), "reused process/log or order")
    require(all(x[k] == y[k] for k in ("package", "settings", "cacheInstanceId", "toolset")), "restart mismatch")
    refs = [r for r in b["artifacts"] if r["role"] in ("stdout", "stderr", "victory", "port")]
    effective = records(second.parent, refs)[0]
    require(effective["profileHit"] is True and effective["sourceFallbackTested"] is True, "profile proof")
    if y["settings"]["lazy"]:
        require(samples[-1]["disk_loaded"] > 0, "no accepted disk blobs")
    else:
        require(effective["manifest"] == "current" and counter(effective, "entries")
                and counter(effective, "manifest_skipped"), "no current manifest reuse")
    return {"prime": x["runId"], "restart": y["runId"], "payloadSha256": y["package"]["payloadSha256"]}
