#requires -Version 5.1
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\release-check.ps1"
. "$PSScriptRoot\..\collect-release-evidence.ps1"

$collectionTests = @'
from contextlib import ExitStack

class Collector(Offline):
    def test_frozen_settings_drift(self):
        settings = self.root / "frozen"
        (settings / "storage").mkdir(parents=True)
        path = settings / "storage/settings"
        path.write_bytes(b"original")
        frozen = title_settings_files(settings)
        save = self.root / "7952987A"
        seed_title(self.root / "prepare", save, settings, frozen, False)
        self.assertEqual((self.root / "prepare" / save.name / "storage/settings").read_bytes(), b"original")
        path.write_bytes(b"drift")
        with self.assertRaisesRegex(ValueError, "title settings seed drift"):
            seed_title(self.root / "changed", save, settings, frozen, False)

    def test_usage(self):
        for args in ([], ["-CollectPlan", "plan", "-Resume", "digest", "-Profile", "profile",
                          "-Dist", "dist", "-JsonOut", "release.json"]):
            result = subprocess.run(["powershell.exe", "-NoProfile", "-File", COLLECTOR, *args], capture_output=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn(b"exactly one of -CollectPlan or -Resume", result.stderr)

    def test_gate_resume_missing_session(self):
        profile = self.root / "profile.json"
        proof.atomic(profile, f.profile())
        args = ["powershell.exe", "-NoProfile", "-File", SCRIPTS / "verify-release-gate.ps1",
                "-Mode", "Full", "-Resume", "a"*64, "-Profile", profile, "-Dist", self.root / "dist",
                "-JsonOut", self.root / "release.json"]
        result = subprocess.run(args, capture_output=True)
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn(b"session.json" if self.root.drive.upper() == PRIVATE_DRIVE else b"private release.json", result.stderr)

    def test_collect_resume(self):
        lock = dict(name="720cpu-60", settings=f.settings())
        self.collect_resume(dict(lock, sha256=proof.digest(lock)), "0.5")

    def test_collect_resume_1080q_60(self):
        self.collect_resume(f.profile(), "0.6666666666666666")

    def collect_resume(self, lock, scale):
        dist = self.root / "dist"
        archive = distribution(dist)
        for name in ("README.md", "CHANGELOG.md", "LICENSE"):
            shutil.copyfile(REPO / name, dist / "vodka-win64" / name)
        pack(dist)
        version = tomllib.loads((REPO / "apps/larp/Cargo.toml").read_text("utf-8"))["package"]["version"]
        candidate = inspect_package(archive, f.REV, version, True)
        base = f.package(self.root / "base", "b")
        root = self.root / "private"
        out = root / "release.json"
        profile = self.root / "profile.json"
        proof.atomic(profile, lock)
        proof.atomic(self.root / "base.json", base)
        plan = dict(game=GAME, baselineStage="base", baselineInventory="base.json", prologue="7952987A",
                    cache="seed", runtime="runtime", settings="settings", suite="suite", virage="virage",
                    log="build.log", notes="notes", manifest="manifest.txt")
        for key, value in plan.items():
            path = self.root / value
            plan[key] = str(path)
            if key in ("log", "notes", "manifest", "game"):
                path.write_text("fixture")
        for folder in ("7952987A/saves", "7952987A/storage", "seed", "runtime"):
            path = self.root / folder
            path.mkdir(parents=True)
            (path / "fixture").write_bytes(b"seed")
        settings = Path(plan["settings"])
        (settings / "storage/settings").mkdir(parents=True)
        (settings / "settings.ini").write_bytes(b"frozen")
        (settings / "storage/settings/video").write_bytes(b"video")
        (settings / "other").write_bytes(b"unrelated")
        checkpoint = Path(plan["prologue"])
        (checkpoint / "storage/settings").mkdir()
        (checkpoint / "storage/settings/video").write_bytes(b"old")
        (checkpoint / "storage/settings/stale").write_bytes(b"stale")
        probe = importlib.import_module("visual-probe")
        originals = [probe.tree_hash(p) for p in (checkpoint, settings, dist)]
        plan.update(runtimeSha256=probe.tree_hash(self.root / "runtime"), buildArgv=["scripts/build-release.ps1"],
                    buildExitCode=0)
        source = self.root / "plan.json"
        proof.atomic(source, plan)
        calls, caches = [], []
        fallback = "LARP_EVIDENCE_TEST_SOURCE_FALLBACK"
        def process(folder, cmd, kind):
            calls.append(kind)
            env = cmd["env"]
            self.assertEqual(env["LARP_EVIDENCE_TELEMETRY"], "1")
            self.assertEqual(proof.read(env["LARP_EVIDENCE_INVENTORY"]), candidate)
            self.assertEqual(env["LARP_FRAME_RATE"], "60")
            self.assertEqual(env["LARP_UPSCALER_SCALE"], scale)
            self.assertEqual(env.get(fallback), "1" if kind == "restart" else None)
            self.assertEqual(Path(cmd["program"]), root / "candidate/vodka.exe")
            self.assertEqual(Path(cmd["cwd"]), root / "candidate")
            self.assertEqual(Path(env["LARP_SHADER_REPLACE"]), root / "candidate/shader-replace")
            caches.append(env["LARP_CACHE_DIR"])
            title = Path(env["LARP_DATA_DIR"]) / checkpoint.name
            self.assertEqual((title / "settings.ini").read_bytes(), b"frozen")
            self.assertEqual((title / "storage/settings/video").read_bytes(), b"video")
            self.assertFalse((title / "other").exists())
            self.assertFalse((title / "storage/settings/stale").exists())
            if kind != "prepare":
                for name in ("saves", "storage"):
                    self.assertEqual((title / name / "fixture").read_bytes(), b"seed")
                (title / "saves/fixture").write_bytes(b"advanced")
            (title / "settings.ini").write_bytes(b"runtime write")
            n = len(calls)
            seed = f.run(self.root / str(n), n, "local", kind)
            p = proof.read(seed / "evidence.json")["payload"]
            p["package"] = candidate
            p["settings"] = dict(lock["settings"])
            if kind == "prologue":
                p["settings"]["weather"] = "on" if env["LARP_RAIN_FIX"] == "1" else "off"
            p["settingsSha256"] = proof.digest(p["settings"])
            f.logs(seed, p, 10_000_000_000, 150_000_000_000)
            rows = telemetry.records(seed, [proof.reference(seed, "victory.log", "victory")])
            for row in rows:
                row["gpuPercent"] = 80
            f.write_rows(folder, rows)
            (folder / "victory.log").rename(folder / "stderr.log")
            (folder / "stdout.log").write_text("mode=Full\nprepared 2/3 shaders (1 cached, 1 newly translated, 2 pipelines, 1 skipped)")
            birth = (proof.timestamp(p["processStartUtc"]) - proof.timestamp("1601-01-01T00:00:00Z"))
            return p["pid"], birth // datetime.timedelta(microseconds=1) * 10, p["startedUtc"], p["endedUtc"]

        def route(root, plan, stage, role, track, visual):
            calls.append((role, track, visual))
            self.assertEqual(stage, root / "candidate" if role == "B" else self.root / "base")
            self.assertNotIn(fallback, proof.profile_env(lock))
            self.assertEqual(proof.profile_env(lock)["LARP_UPSCALER_SCALE"], scale)
            with patch.object(f, "settings", return_value=lock["settings"].copy()), \
                    patch.object(f, "package", return_value=candidate if role == "B" else base):
                return f.run(root / str(len(calls)), len(calls), role, "visual" if visual else "scored", track,
                             preset=lock["name"])
        real_cli = cli
        def validate(*args, **kwargs):
            if args[0] == "validate" and args[-1] == "releaseInput":
                # Synthetic expanded route hashes are only present in this process.
                doc = proof.validate(proof.read(args[1]), root, "releaseInput")
                proof.consume(doc, root)
                return doc
            return real_cli(*args, **kwargs)
        with ExitStack() as stack:
            for key, value in dict(idle=lambda phase: None, run_process=process, virage_run=route,
                    versions=lambda *a: None, installer=lambda *a: None, translation=lambda *a: None,
                    git=lambda *a: f.REV, provenance=lambda *a: (base, None), cli=validate,
                    tests=lambda dist, results: results.append(dict(name="fixture", discovered=1, executed=1, failed=0))).items():
                stack.enter_context(patch("__main__." + key, value))
            stack.enter_context(patch("__main__.PRIVATE_DRIVE", self.root.drive.upper()))
            stack.enter_context(patch.object(probe, "verify_suite"))
            # test-virage.py separately exercises the full H.264 decoder.
            stack.enter_context(patch.object(review, "decode"))
            self.assertEqual(collection("collect", source, dist, profile, out), 3)
            self.assertEqual(calls[:5], ["prepare", "prime", "restart", "prologue", "prologue"])
            self.assertEqual([r[2] for r in calls[5:]], [False]*4 + [True]*6)
            self.assertEqual(len(set(caches[:3])), 1)
            self.assertEqual(len(set(caches)), 3)
            self.assertEqual([probe.tree_hash(p) for p in (checkpoint, settings, dist)], originals)
            digest = proof.sha(root / "session.json")
            def resume():
                return collection("resume", digest, dist, profile, out)
            with self.assertRaisesRegex(ValueError, "stale session"):
                collection("resume", "0"*64, dist, profile, out)
            self.assertEqual(resume(), 3)
            for suite in TRACKS:
                doc = proof.read(root / (suite + "-bundle.json"))
                doc["payload"].update(reviewer="fixture", reviewedUtc=proof.now(), decision="approved",
                                      findings=["fixture"])
                proof.atomic(root / (suite + "-review.json"), doc)
            review_path = root / (TRACKS[0] + "-review.json")
            original = proof.read(review_path)
            proof.atomic(review_path, dict(original, id=f.uid(123)))
            with self.assertRaisesRegex(ValueError, "another bundle"):
                resume()
            proof.atomic(review_path, dict(original, payload=dict(original["payload"], decision="defect")))
            self.assertEqual(resume(), 1)
            proof.atomic(review_path, original)
            self.assertEqual(resume(), 0, proof.read(out)["checks"][-1])
            self.assertEqual(proof.read(out)["verdict"], "PASS")
            self.assertEqual(len(calls), 15)
            (root / ZIP).write_bytes(b"stale")
            with self.assertRaisesRegex(ValueError, "artifact changed"):
                resume()
            self.assertFalse(out.exists(), "failed resume left a stale PASS")
            proof.atomic(out, dict(kind="unrelated"))
            with self.assertRaisesRegex(ValueError, "unrelated data"):
                resume()
            self.assertEqual(proof.read(out)["kind"], "unrelated")

unittest.main(argv=["collector"], verbosity=2)
'@
Invoke-Proof ((Get-CollectionAdapter) + [Environment]::NewLine + $collector) ($fixtureAdapter + [Environment]::NewLine + $collectionTests)
