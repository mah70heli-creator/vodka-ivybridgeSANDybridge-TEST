"""Offline contract and package/restart regression tests."""
import copy
import itertools
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import make_fixture as f
from make_fixture import proof, telemetry

CASES = proof.read(Path(__file__).with_name("cases.json"))


class Contract(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir=f.scratch())
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def cli(self, *args):
        return subprocess.run([sys.executable, "-I", "-B", proof.__file__, *map(str, args)],
                              capture_output=True, check=False)

    def test_cases(self):
        self.assertEqual({x["id"] for x in CASES}, set("SELF TELEMETRY ASYMMETRIC PARTIAL HITCH VISUAL REBUILD RESTART".split()))
        for x in CASES:
            self.assertEqual(proof.CODES[x["verdict"]], x["exitCode"])

    def test_precedence(self):
        order = ["unverified", "fail", "review", "pass"]
        for size in range(1, 5):
            for statuses in itertools.permutations(order, size):
                result = proof.reduce_checks([proof.check(k, "pair", k) for k in statuses])
                self.assertEqual(result["verdict"], list(proof.CODES)[min(map(order.index, statuses))])
                self.assertEqual(len(result["checks"]), size)
        with self.assertRaises(ValueError):
            proof.reduce_checks([])

    def test_strict_decoder(self):
        for value in ('{"a":1,"a":2}', 'NaN', 'Infinity', '-Infinity', '1e309', '{"bad":'):
            with self.subTest(value=value), self.assertRaises(ValueError):
                proof.loads(value)
        self.assertEqual(proof.loads("99999999999999991"), 99999999999999991)
        path = f.run(self.root / "local", 1, "local", "localWarm") / "evidence.json"
        original = proof.read(path)
        proof.validate(original, path.parent)
        for section, key, value in (("", "kind", "ok"), ("", "schemaVersion", True),
                                    ("", "schemaVersion", 2), ("", "extra", False),
                                    ("", "createdUtc", "2026-13-01T00:00:00Z"),
                                    ("payload", "mode", "unknown"), ("payload", "pid", True),
                                    ("payload", "exitCode", -1), ("payload", "runId", "")):
            doc = copy.deepcopy(original)
            (doc[section] if section else doc)[key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                proof.validate(doc)
        for key in original["payload"]:
            doc = copy.deepcopy(original)
            del doc["payload"][key]
            with self.assertRaises(ValueError):
                proof.validate(doc)
        self.assertEqual(self.cli("validate", path, "--kind", "run").returncode, 0)
        self.assertEqual(self.cli("validate", path, "--kind", "release").returncode, 2)

    def test_preset(self):
        lock = f.profile()
        s = lock["settings"]
        proof.check_profile(lock, s)
        for cap in (30, 60):
            preset = dict(name=f"1080q-{cap}", settings=dict(s, frameCap=cap))
            env = proof.profile_env(dict(preset, sha256=proof.digest(preset)))
            self.assertEqual(float(env["LARP_UPSCALER_SCALE"]), 2 / 3)
            self.assertEqual(env["LARP_FRAME_RATE"], str(cap))
        path = self.root / "expected.json"
        proof.atomic(path, s)
        self.assertEqual(proof.loads(self.cli("profile", path, "--preset", "1080q-60").stdout), lock)
        local = proof.loads(self.cli("profile", path, "--preset", "local").stdout)
        with self.assertRaisesRegex(ValueError, "local profile"):
            proof.profile_settings(local)
        for key, value in (("driver", "other"), ("adapter", "other"), ("frameCap", 30),
                           ("weather", "rain"), ("lazy", True), ("preset", "wrong")):
            with self.subTest(key=key), self.assertRaises(ValueError):
                proof.check_profile(lock, dict(s, **{key: value}))
        for mode in ("rain", "on", "off"):
            proof.check_profile(lock, dict(s, weather=mode), mode)
        wrong = dict(name=lock["name"], settings=dict(s, frameCap=30))
        with self.assertRaisesRegex(ValueError, "wrong preset"):
            proof.check_profile(dict(wrong, sha256=proof.digest(wrong)), wrong["settings"])
        with self.assertRaisesRegex(ValueError, "changed profile"):
            proof.profile_settings(dict(lock, settings=dict(s, driver="other")))

    def test_visual_callback(self):
        run = f.run(self.root / "B", 1, "B")
        ref = proof.reference(self.root, "B/evidence.json", "candidate")
        doc = dict(artifacts=[ref], payload=dict(bundleSha256="c" * 64, decision="defect"))
        path = self.root / "decision.json"
        proof.atomic(path, doc)
        with patch.dict(os.environ, VODKA_EVIDENCE_FIXTURE="0"), patch("subprocess.run") as call:
            proof.review_outcome(doc, path)
            event = proof.loads(call.call_args.kwargs["input"])
            self.assertEqual(call.call_args.args[0][-1], "--terminal")
            self.assertEqual(event["revision"], proof.read(run / "evidence.json")["payload"]["package"]["revision"])
            self.assertEqual(event["verification"], "failed")
            self.assertNotIn("disposition", event)

    def test_paths(self):
        for bad in ("", "../file", "/etc", "file/..", "a//b", "a/./b", "C:/a", "a:b", "a\\b", "LPT1", "x."):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                proof.safe_name(bad)
        path = self.root / "a"
        path.write_text("foo")
        ref = proof.reference(self.root, "a", "test")
        path.write_text("bar")
        with self.assertRaises(ValueError):
            proof.verify(self.root, ref)
        with patch.object(Path, "lstat", return_value=type("Info", (), dict(st_mode=0, st_file_attributes=1024))()):
            with self.assertRaises(ValueError):
                proof.local(self.root, "a")
        if os.name != "nt":
            (self.root / "link").symlink_to(path)
            with self.assertRaises(ValueError):
                proof.local(self.root, "link")

    def test_zip(self):
        root = self.root / "package"
        pkg = f.package(root)
        archive = Path(shutil.make_archive(str(self.root / "build"), "zip", root))
        proof.verify_package(pkg, archive)
        zip_ref = proof.reference(self.root, archive.name, "zip")
        for name in ("../file", "VODKA.EXE", "C:/x", "a\\b", "bad "):
            broken = self.root / "bad.zip"
            shutil.copyfile(archive, broken)
            with zipfile.ZipFile(broken, "a") as stream:
                stream.writestr(name, b"x")
            with self.subTest(name=name), self.assertRaises(ValueError):
                proof.verify_package(pkg, broken)
        archive.write_bytes(b"swapped")
        with self.assertRaises(ValueError):
            proof.verify(self.root, zip_ref)

    def test_rebuild(self):
        root = self.root / "package"
        pkg = f.package(root)
        for x in pkg["files"]:
            path = root / x["path"]
            old = path.read_bytes()
            path.write_bytes(old[:-1] + b"!")
            with self.subTest(path=path), self.assertRaises(ValueError):
                proof.verify_package(pkg, root)
            path.write_bytes(old)
        path = root / "shader-replace/base.dxil"
        renamed = path.with_suffix(".views")
        path.rename(renamed)
        for change in ("renamed", "removed", "added"):
            if change == "removed":
                renamed.unlink()
            if change == "added":
                path.write_bytes(b"inert VODKA-BUILD-ID: fixture ashader-replace/base.dxil")
                renamed.write_bytes(b"extra")
            with self.subTest(change=change), self.assertRaises(ValueError):
                proof.verify_package(pkg, root)

    def test_restart(self):
        for lazy in (True, False):
            base = self.root / str(lazy)
            paths = [f.run(base / mode, i, "local", mode, lazy=lazy) / "evidence.json"
                     for i, mode in enumerate(("prime", "restart"), 1)]
            a, b = paths
            telemetry.restart(a, b)
            self.assertEqual(self.cli("restart", a, b).returncode, 0)
            for pair in ((a, a), (b, a)):
                with self.assertRaises(ValueError):
                    telemetry.restart(*pair)
            doc = proof.read(b)
            root = b.parent
            for key, value in (("pid", 101), ("startedUtc", "2024-01-01T00:00:00Z"),
                               ("cacheInstanceId", f.uid(90))):
                modified = copy.deepcopy(doc)
                modified["payload"][key] = value
                proof.atomic(b, modified)
                with self.assertRaises(ValueError):
                    telemetry.restart(a, b)
            proof.atomic(b, doc)
            log = root / "victory.log"
            original = log.read_bytes()
            for old, new in ([(b'"disk_loaded":3', b'"disk_loaded":0,"loaded_with_blob":123')] if lazy else [
                    (b'"current"', b'"stale"'), (b'"manifest_skipped":1', b'"manifest_skipped":0')]) + [
                    (b'"sourceFallbackTested":true', b'"sourceFallbackTested":false'),
                    (b'"profileHit":true', b'"profileHit":false'), (b'"shader_misses":0', b'"shader_misses":1')]:
                log.write_bytes(original.replace(old, new))
                f.rehash(root)
                with self.subTest(key=old), self.assertRaises(ValueError):
                    telemetry.restart(a, b)
            shutil.copyfile(a.parent / "victory.log", log)
            f.rehash(root)
            with self.assertRaises(ValueError):
                telemetry.restart(a, b)

    def test_process_timestamp_precision(self):
        root = f.run(self.root / "local", 1, "local", "localWarm")
        doc = proof.read(root / "evidence.json")
        p = doc["payload"]
        p["processStartUtc"] = p["processStartUtc"].replace("Z", ".0000000Z")
        telemetry.parse(root, proof.validate(doc, root))
        rows = telemetry.records(root, [proof.reference(root, "victory.log", "victory")])
        rows[-1]["processStartUtc"] = p["processStartUtc"].replace(".0000000", ".0000010")
        f.write_rows(root, rows)
        with self.assertRaisesRegex(ValueError, "foreign log"):
            telemetry.parse(root, f.rehash(root, doc))

    def test_restart_reuse_guard(self):
        a, b = [f.run(self.root / mode, i, "local", mode) / "evidence.json"
                for i, mode in enumerate(("prime", "restart"), 1)]
        first, second = proof.read(a), proof.read(b)
        telemetry.restart(a, b)
        for key in ("id", "runId", "pid", "startedUtc"):
            doc = copy.deepcopy(second)
            p = doc["payload"]
            if key == "id":
                doc["id"] = first["id"]
            elif key == "startedUtc":
                p[key] = first["payload"]["processStartUtc"]
            else:
                p[key] = first["payload"][key]
            # Rebuild matching log identities so each run is independently valid.
            window = p["telemetry"]
            f.logs(b.parent, p, window["startQpcNs"], window["endQpcNs"])
            f.rehash(b.parent, doc)
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "reused process/log or order"):
                telemetry.restart(a, b)

    def test_profile_claim_with_only_source_fallback(self):
        for lazy, reason in ((True, "no accepted disk blobs"), (False, "no current manifest reuse")):
            a, b = [f.run(self.root / str(lazy) / mode, i, "local", mode, lazy=lazy) / "evidence.json"
                    for i, mode in enumerate(("prime", "restart"), 1)]
            rows = telemetry.records(b.parent, [proof.reference(b.parent, "victory.log", "victory")])
            rows[0].update(profileHit=True, sourceFallbackTested=True, manifest_skipped=0)
            for sample in rows[3:-1]:
                sample["disk_loaded"] = 0
            f.write_rows(b.parent, rows)
            f.rehash(b.parent)
            with self.subTest(lazy=lazy), self.assertRaisesRegex(ValueError, reason):
                telemetry.restart(a, b)

    def test_atomic_and_cli(self):
        root = self.root / "package with space"
        pkg = f.package(root)
        args = ("inventory", root, "--revision", f.REV, "--build-id", "fixture", "--version", "0.7.8")
        result = self.cli(*args)
        self.assertEqual(proof.loads(result.stdout), pkg)
        failed = self.cli(*args, "--json-out", root)
        self.assertEqual((failed.returncode, failed.stdout), (2, b""))
        path = self.root / "out.json"
        proof.atomic(path, pkg)
        with patch.object(os, "replace", side_effect=OSError("busy")), self.assertRaises(OSError):
            proof.atomic(path, {})
        self.assertEqual(proof.read(path), pkg)
        self.assertFalse(list(self.root.glob("out.json.*")))


if __name__ == "__main__":
    unittest.main(verbosity=2)
