"""Strict v1 evidence I/O. All CLI paths are individual argv elements."""
import argparse
import datetime as dt
import hashlib
import json
import math
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import uuid
import zipfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
CODES = {"INVALID": 2, "REGRESSION": 1, "REVIEW REQUIRED": 3, "PASS": 0}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def unique(pairs):
    result = {}
    for k, v in pairs:
        require(k not in result, f"duplicate key {k}")
        result[k] = v
    return result


def finite(value):
    n = float(value)
    require(math.isfinite(n), "nonfinite number")
    return n


def loads(data):
    return json.loads(data, object_pairs_hook=unique, parse_float=finite, parse_constant=finite)


def read(path):
    return loads(Path(path).read_text(encoding="utf-8-sig"))


def canonical(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=False, allow_nan=False,
                      separators=(",", ":")).encode("utf-8")


def digest(value):
    return hashlib.sha256(canonical(value)).hexdigest()


def sha(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def atomic(path, value):
    path = Path(path)
    data = canonical(value) + b"\n"
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=path.name + ".", delete=False) as temp:
        try:
            temp.write(data)
            temp.flush()
            os.fsync(temp.fileno())
            temp.close()
            os.replace(temp.name, path)
        finally:
            temp.close()
            Path(temp.name).unlink(missing_ok=True)


SCHEMA = read(HERE / "v1.schema.json")
TYPES = {"string": (str,), "boolean": (bool,), "integer": (int,), "number": (int, float),
         "object": (dict,), "array": (list,), "null": (type(None),)}


def timestamp(value):
    return dt.datetime.fromisoformat(value.replace("Z", "+00:00"))


def schema(value, spec=SCHEMA, path="$"):
    """Interpret only the assertions used by our bundled, closed 2020-12 schema."""
    if isinstance(spec, str):
        spec = SCHEMA["$defs"][spec]
    if "$ref" in spec:
        return schema(value, spec["$ref"].split("/")[-1], path)
    if "oneOf" in spec:
        matches, errors = 0, []
        for branch in spec["oneOf"]:
            try:
                schema(value, branch, path)
                matches += 1
            except ValueError as e:
                errors.append(str(e))
        require(matches == 1, " | ".join(dict.fromkeys(errors)) or path)
        return
    if "type" in spec:
        require(type(value) in TYPES[spec["type"]], f"{path} requires {spec['type']}")
    if "const" in spec or "enum" in spec:
        require(any(type(value) is type(x) and value == x for x in spec.get("enum", [spec.get("const")])),
                f"{path} invalid choice")
    if "minimum" in spec:
        require(value >= spec["minimum"], f"{path} below minimum")
    if "pattern" in spec:
        require(re.fullmatch(spec["pattern"], value), f"{path} invalid format")
    if "format" in spec:
        timestamp(value)
    if "minLength" in spec:
        require(len(value.strip()) >= spec["minLength"], f"{path} empty")
    if "properties" in spec:
        bad = set(spec["required"]) - value.keys()
        if not spec["additionalProperties"]:
            bad |= value.keys() - spec["properties"].keys()
        require(not bad, f"{path} missing or unknown {sorted(bad)}")
        for key, sub in spec["properties"].items():
            schema(value[key], sub, path + "." + key)
    if "items" in spec:
        require(len(value) >= spec["minItems"], f"{path} too short")
        for i, item in enumerate(value):
            schema(item, spec["items"], f"{path}[{i}]")


def safe_name(name):
    for part in name.split("/"):
        require(part and part[-1] not in " ." and not re.search(r'[\x00-\x1f\\:*?"<>|]', part)
                and not re.match(r"(?i)^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)", part),
                f"unsafe relative path {name}")
    return name


def plain(path):
    info = path.lstat()
    require(not stat.S_ISLNK(info.st_mode) and not getattr(info, "st_file_attributes", 0)
            & stat.FILE_ATTRIBUTE_REPARSE_POINT, f"link or reparse point {path}")
    return path


def local(root, name):
    path = plain(Path(root))
    for part in safe_name(name).split("/"):
        path = plain(path / part)
    require(path.is_file(), f"expected file {name}")
    return path


def reference(root, name, role):
    path = local(root, name)
    return dict(role=role, path=name, bytes=path.stat().st_size, sha256=sha(path))


def verify(root, ref):
    schema(ref, "reference")
    require(reference(root, ref["path"], ref["role"]) == ref, "artifact changed " + ref["path"])
    return Path(root) / ref["path"]


def tree(root):
    for entry in plain(Path(root)).iterdir():
        if plain(entry).is_dir():
            yield from tree(entry)
        else:
            require(entry.is_file(), "non-regular file")
            yield entry


def file_role(name):
    return "sidecar" if name.startswith("shader-replace/") else (
        "executable" if name in ("vodka.exe", "vodka-launcher.exe") else "file")


def file_list(root):
    root = Path(root)
    if root.is_dir():
        for path in tree(root):
            name = path.relative_to(root).as_posix()
            yield reference(root, name, file_role(name))
    else:
        with zipfile.ZipFile(plain(root)) as archive:
            seen = set()
            for entry in archive.infolist():
                name = safe_name(entry.filename.removesuffix("/"))
                mode = stat.S_IFMT(entry.external_attr >> 16)
                require(name.casefold() not in seen and entry.orig_filename == entry.filename
                        and not entry.external_attr & stat.FILE_ATTRIBUTE_REPARSE_POINT
                        and mode in (0, stat.S_IFDIR if entry.is_dir() else stat.S_IFREG), "unsafe ZIP entry")
                seen.add(name.casefold())
                if not entry.is_dir():
                    with archive.open(entry) as stream:
                        yield dict(role=file_role(name), path=name, bytes=entry.file_size,
                                   sha256=hashlib.file_digest(stream, "sha256").hexdigest())


def inventory(files):
    names = [safe_name(f["path"]) for f in files]
    folded = {p.casefold() for p in names}
    require(names == sorted(names, key=str.encode) and len(folded) == len(names), "duplicate or unsorted file")
    for name in folded:
        require(not any(p.as_posix() in folded for p in Path(name).parents), "file shadows directory")
    require({"vodka.exe", "vodka-launcher.exe"} <= set(names) and
            any(n.startswith("shader-replace/") for n in names), "incomplete package")
    full, sides = hashlib.sha256(), hashlib.sha256()
    for f in files:
        require(f["role"] == file_role(f["path"]) and (f["role"] == "file" or f["bytes"]), "package role/size")
        line = (f["sha256"] + "  " + f["path"] + "\n").encode()
        full.update(line)
        if f["role"] == "sidecar":
            sides.update(line)
    return dict(payloadSha256=full.hexdigest(), sidecarsSha256=sides.hexdigest())


def package(root, revision, build_id, version):
    files = sorted(file_list(root), key=lambda f: f["path"].encode())
    result = dict(revision=revision, buildId=build_id, version=version, files=files, **inventory(files))
    schema(result, "package")
    return result


def verify_package(pkg, root=None):
    schema(pkg, "package")
    hashes = inventory(pkg["files"])
    require(all(pkg[key] == value for key, value in hashes.items()), "package digest mismatch")
    if root is not None:
        require(package(root, pkg["revision"], pkg["buildId"], pkg["version"]) == pkg, "package changed")


def now():
    return dt.datetime.now(dt.timezone.utc).isoformat().replace("+00:00", "Z")


def envelope(kind, payload, artifacts, tool=__file__, revision=None):
    if revision is None:
        proc = subprocess.run(["git", "rev-parse", "HEAD"], cwd=HERE, capture_output=True, text=True)
        revision = proc.stdout.strip() if not proc.returncode else "0" * 40
    return dict(schemaVersion=1, kind=kind, id=str(uuid.uuid4()), createdUtc=now(),
                producer=dict(revision=revision, toolSha256=sha(tool)), artifacts=artifacts, payload=payload)


# Scale is the requested percentage, before backend-specific tile rounding.
PRESETS = {"1080q-60": (1920, 1080, 67, 60), "1080q-30": (1920, 1080, 67, 30),
           "720cpu-60": (1280, 720, 50, 60), "4k-default-30": (3840, 2160, 50, 30)}


def profile_settings(lock, scenario=None, *, local=False):
    schema(lock, "profileLock")
    s = lock["settings"]
    require(lock["sha256"] == digest(dict(name=lock["name"], settings=s)), "changed profile lock")
    if lock["name"] == "local":
        require(local and scenario is None, "local profile cannot qualify a release")
        return s
    require(tuple(s[k] for k in ("width", "height", "internalScale", "frameCap")) == PRESETS[lock["name"]]
            and s["upscaler"] in ("dlss", "fsr") and s["weather"] == "track"
            and not s["lazy"] and (s["internalScale"] != 67 or s["quality"] == "quality"),
            "wrong preset settings")
    if scenario in ("on", "off", "rain"):
        return dict(s, weather=scenario)
    if scenario == "lazy":
        return dict(s, lazy=True)
    require(scenario is None, "unknown profile exception")
    return s


def check_profile(lock, settings, scenario=None):
    schema(settings, "settings")
    require(settings == profile_settings(lock, scenario), "effective settings differ from locked profile")


def profile_env(lock):
    s = profile_settings(lock)
    # The wire percentage is rounded. The runtime parses the raw f64 ratio.
    scale = 2 / 3 if s["internalScale"] == 67 else s["internalScale"] / 100
    return dict(LARP_RESOLUTION=f"{s['width']}x{s['height']}", LARP_FRAME_RATE=str(s["frameCap"]),
                LARP_UPSCALER=s["upscaler"], LARP_UPSCALER_SCALE=repr(scale),
                LARP_LAZY_PIPELINES="0", LARP_EVIDENCE_TELEMETRY="1")


def check_release_profiles(root, p):
    lock = p["profileLock"]
    def run(base, ref, scenario=None):
        file = verify(base, ref)
        data = validate(read(file), file.parent, "run")
        settings = data["payload"]["settings"]
        if scenario == "track":
            scenario = "rain" if data["payload"]["track"]["name"] == "vodka-rain-gate" else None
        if scenario == "restart":
            scenario = "lazy" if settings["lazy"] else None
        check_profile(lock, settings, scenario)
        return file.parent, data
    run(root, p["prepare"])
    folder, on = run(root, p["prologue"], "on")
    control, = [item for item in on["artifacts"] if item["role"] == "rainControl"]
    run(folder, control, "off")
    for pair in p["restarts"]:
        for ref in pair.values():
            run(root, ref, "restart")
    for ref in p["comparisons"]:
        path = verify(root, ref)
        for item in read(path)["artifacts"]:
            if item["role"] in ("baseline", "candidate"):
                run(path.parent, item, "track")
    # review.replay also requires each visual subject to match its scored subject.


def check(code, scope, status="pass", observed=None, expected=None, refs=()):
    return dict(id=code, scope=scope, status=status, observed=observed, expected=expected,
                evidenceRefs=list(refs))


def reduce_checks(checks):
    require(checks, "empty gate")
    for item in checks:
        schema(item, "check")
    statuses = {c["status"] for c in checks}
    verdict = next(v for k, v in zip(("unverified", "fail", "review", "pass"), CODES) if k in statuses)
    return dict(verdict=verdict, exitCode=CODES[verdict], checks=checks,
                reasons=[c["scope"] + "/" + c["id"] for c in checks if c["status"] != "pass"])


def report(kind, payload, checks, artifacts=(), diagnostics=(), **kwargs):
    result = envelope(kind, payload, list(artifacts), **kwargs)
    result.update(diagnostics=list(diagnostics), **reduce_checks(checks))
    validate(result)
    return result


def validate(doc, root=None, kind=None):
    schema(doc)
    canonical(doc)
    require(kind is None or doc["kind"] == kind, "wrong evidence kind")
    payload = doc["payload"]
    names = set()
    for ref in doc["artifacts"]:
        key = safe_name(ref["path"]).casefold()
        require(key not in names, "duplicate artifact")
        names.add(key)
        if root is not None:
            verify(root, ref)
    if payload.get("package") is not None:
        verify_package(payload["package"])
    if "checks" in doc:
        for k, v in reduce_checks(doc["checks"]).items():
            require(doc[k] == v, "forged report " + k)
    if doc["kind"] == "releaseInput":
        profile_settings(payload["profileLock"])
    if doc["kind"] == "run":
        require(timestamp(payload["startedUtc"]) <= timestamp(payload["processStartUtc"])
                < timestamp(payload["endedUtc"]) and payload["exitCode"] == 0, "process lifetime")
        require(digest(payload["settings"]) == payload["settingsSha256"], "settings changed")
        require(payload["telemetry"]["endQpcNs"] > payload["telemetry"]["startQpcNs"], "empty window")
        require(doc["artifacts"], "missing run artifacts")
    if doc["kind"] == "comparison":
        if doc["verdict"] == "INVALID":
            require(not payload["headlineDeltas"] and all(x.get("diagnosticOnly") is True
                    for x in doc["diagnostics"]), "invalid headline")
        else:
            require(payload["baseline"] and payload["candidate"] and payload["legs"]
                    and all(x["valid"] for x in payload["legs"])
                    and len(payload["headlineDeltas"]) == len(payload["legs"]), "incomplete comparison")
            require(doc["verdict"] != "PASS" or payload["reviewRef"], "missing review")
    if doc["kind"] == "release" and doc["verdict"] == "PASS":
        require(payload["mode"] == "release" and payload["package"] and payload["inputSha256"]
                and payload["tests"] and all(t["discovered"] == t["executed"] > 0 and not t["failed"]
                                            for t in payload["tests"]), "unverified release")
    if doc["kind"] == "playtest" and doc["verdict"] == "PASS":
        require(payload["backup"] and payload["configSha256"], "missing rollback reference")
        if payload["operation"] == "stage":
            profile_settings(payload["profileLock"], local=True)
            drain = payload["drain"]
            require(payload["localWarm"] and payload["prepare"] and payload["package"]
                    and not payload["contention"] and payload["rollback"] == "none" and len(drain) >= 2
                    and all(not x["making"] and not x["pending_writes"] for x in drain)
                    and all(x["present"] < y["present"] for x, y in zip(drain, drain[1:])), "local drain")
        else:
            require(payload["rollback"] == "restored", "rollback failed")
    return doc


def emit(doc, path=None):
    if path:
        atomic(path, doc)
    else:
        sys.stdout.buffer.write(canonical(doc) + b"\n")
        sys.stdout.buffer.flush()
    return doc.get("exitCode", 0) if isinstance(doc, dict) else 0


def review_outcome(doc, path):
    # A visual decision verifies rendering only. It cannot accept or reject code.
    if os.getenv("VODKA_EVIDENCE_FIXTURE") == "1":
        return
    try:
        ref, = [r for r in doc["artifacts"] if r["role"] == "candidate"]
        pkg = read(verify(path.parent, ref))["payload"]["package"]
        p = doc["payload"]
        event = dict(terminal=True, operation="review", operationKey=p["bundleSha256"],
                     task=os.getenv("VODKA_TASK_ID") or "visual/" + p["bundleSha256"][:32],
                     revision=pkg["revision"], evidenceSha256=sha(path),
                     verification="passed" if p["decision"] == "approved" else "failed")
        subprocess.run(["node", str(HERE.parent / "outcomes.mjs"), "--terminal"],
                       input=canonical(event), timeout=15, check=True)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        print("Review outcome logging failed", file=sys.stderr)


def outcome(doc, path=None):
    hook = HERE.parent / "outcomes.mjs"
    if not hook.is_file() or os.getenv("VODKA_EVIDENCE_FIXTURE") == "1":
        return
    try:
        if path:
            args, data = ["--report", str(Path(path).resolve())], None
        else:
            # The adapter also accepts a sanitized terminal event on stdin.
            p = doc["payload"]
            args = []
            data = canonical(dict(kind=doc["kind"], revision=doc["producer"]["revision"],
                                  subject=[p["baseline"], p["candidate"], p["policySha256"]],
                                  evidenceSha256=digest(doc), reasonCodes=[x["id"] for x in doc["checks"]
                                  if x["status"] != "pass"], verification={"PASS": "passed",
                                  "REGRESSION": "failed"}.get(doc["verdict"], "unverified")))
        subprocess.run(["node", str(hook), *args], input=data, stdout=subprocess.DEVNULL, timeout=15, check=True)
    except (OSError, subprocess.SubprocessError) as e:
        print(f"outcome logging failed: {e}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    for action in ("inventory", "validate", "package", "reduce", "report", "restart", "profile"):
        cmd = commands.add_parser(action)
        cmd.add_argument("input", type=Path)
        cmd.add_argument("--json-out", type=Path)
        if action == "profile":
            cmd.add_argument("--preset", choices=["local", *PRESETS], required=True)
        if action == "inventory":
            for name in ("revision", "build-id", "version"):
                cmd.add_argument("--" + name, required=True)
        if action in ("validate", "package"):
            cmd.add_argument("--root", type=Path)
            cmd.add_argument("--kind")
        if action == "restart":
            cmd.add_argument("second", type=Path)
    args = parser.parse_args()
    try:
        if args.action == "inventory":
            result = package(args.input, args.revision, args.build_id, args.version)
        else:
            data = read(plain(args.input))
            if args.action == "profile":
                result = dict(name=args.preset, settings=data)
                result["sha256"] = digest(result)
                profile_settings(result, local=True)
            elif args.action == "validate":
                result = validate(data, args.root or args.input.parent, args.kind)
                consume(result, args.root or args.input.parent)
            elif args.action == "package":
                verify_package(data, args.root)
                result = data
            elif args.action == "reduce":
                result = reduce_checks(data)
            elif args.action == "restart":
                import telemetry
                result = telemetry.restart(args.input, args.second)
            else:
                result = report(**data)
        return emit(result, args.json_out)
    except Exception as exc:
        print(f"INVALID: {exc}", file=sys.stderr)
        return 2


def consume(doc, root):
    """Verify nested evidence using original files. Never inherit a stored PASS."""
    import telemetry
    kind, p = doc["kind"], doc["payload"]
    if kind == "run":
        if p["mode"] in ("scored", "visual"):
            import importlib
            sys.path.insert(0, str(HERE.parent / "virage"))
            module = importlib.import_module("compare-virage-runs")
            run = module.Run(root, p["mode"])
            require(run.doc == doc and not run.errors, "incomplete recording")
            if p["mode"] == "visual":
                import review
                review.media(run)
        else:
            telemetry.parse(root, doc)
    elif kind == "releaseInput":
        def path(ref):
            return verify(root, ref)
        check_release_profiles(root, p)
        verify_package(p["package"], path(p["zip"]))
        for name in ("build", "setup", "checksums"):
            path(p[name])
        for name in ("prepare", "prologue"):
            run = path(p[name])
            raw = validate(read(run), run.parent, "run")
            require(raw["payload"]["mode"] == name and raw["payload"]["package"] == p["package"], name)
            telemetry.parse(run.parent, raw)
        for pair in p["restarts"]:
            telemetry.restart(path(pair["prime"]), path(pair["restart"]), p["package"])
        tracks, linked, reviews = set(), set(), set()
        for key, expected in (("comparisons", "comparison"), ("reviews", "review")):
            for ref in p[key]:
                file = path(ref)
                nested = validate(read(file), file.parent, expected)
                consume(nested, file.parent)
                if expected == "comparison":
                    linked.add(nested["payload"]["reviewRef"]["sha256"])
                    tracks.update(x["route"] for x in nested["payload"]["legs"])
                else:
                    reviews.add(ref["sha256"])
                candidate = (nested["payload"]["candidate"] if key == "comparisons"
                             else nested["payload"]["subjects"][1])
                require(candidate["payloadSha256"] == p["package"]["payloadSha256"], "stale proof")
        require(linked == reviews and tracks == {"jason-house", "vice-city-downtown-1",
                "fast-drive", "rain-day-night"}, "missing comparison/review coverage")
    elif kind == "playtest" and doc["verdict"] == "PASS":
        verify(root, p["backup"])
        if p["operation"] == "stage":
            expected = profile_settings(p["profileLock"], local=True)
            for key in ("prepare", "localWarm"):
                file = verify(root, p[key])
                raw = validate(read(file), file.parent, "run")
                require(raw["payload"]["package"] == p["package"] and raw["payload"]["mode"] == key,
                        "playtest package/mode")
                telemetry.parse(file.parent, raw)
                require(raw["payload"]["settings"] == expected, "playtest settings drift")
    elif kind == "release" and doc["verdict"] == "PASS":
        ref, = [r for r in doc["artifacts"] if r["role"] == "releaseInput"]
        file = verify(root, ref)
        evidence = validate(read(file), file.parent, "releaseInput")
        require(ref["sha256"] == p["inputSha256"] and evidence["payload"]["package"] == p["package"],
                "release input binding")
        consume(evidence, file.parent)
    elif kind in ("comparison", "review"):
        import importlib
        sys.path.insert(0, str(HERE.parent / "virage"))
        module = importlib.import_module("compare-virage-runs")
        module.revalidate(doc, Path(root))


if __name__ == "__main__":
    sys.modules["proof"] = sys.modules[__name__]
    raise SystemExit(main())
