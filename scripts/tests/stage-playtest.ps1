#requires -Version 5.1
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\release-check.ps1"
. "$PSScriptRoot\..\stage-playtest.ps1"

$stageTests = @'
def fixture_birth(start):
    delta = proof.timestamp(start) - proof.timestamp("1601-01-01T00:00:00Z")
    return ((delta.days * 86400 + delta.seconds) * 1_000_000 + delta.microseconds) * 10

class ProcessAdapter(Offline):
    def test_filetime_precision(self):
        base = proof.timestamp("2026-12-16T11:22:33Z")
        for us in range(100):
            start = (base + datetime.timedelta(microseconds=us)).isoformat()
            ft = fixture_birth(start)
            for offset in range(-2, 13):
                self.assertEqual(matches_birth(start, ft + offset), 0 <= offset < 10, (us, offset))

    def test_close_timeout_blocks_rollback(self):
        with patch("_winapi.WaitForSingleObject", return_value=_winapi.WAIT_TIMEOUT) as wait, \
                patch("__main__.live_ready", return_value=(True, [])), \
                patch("__main__.request_close", side_effect=ValueError("no window")) as close:
            with self.assertRaises(PendingSession):
                wait_warm(9, 12, 34, self.root, warm_timeout=0, close_timeout=7)
            close.assert_called_once_with(12, 34)
            wait.assert_called_with(9, 7000)

    def test_inert_job(self):
        cmd = dict(program=sys.executable, args=["-I", "-B", "-c", "print(123)"],
                   env={}, cwd=str(self.root))
        with patch("__main__.idle"):
            pid, birth, _, _ = run_process(self.root, cmd, "prepare")
        self.assertTrue(pid and birth)
        self.assertEqual((self.root / "stdout.log").read_text().strip(), "123")

    def test_inert_warm_job(self):
        # Exercise real redirected handles, the job and normal exit. Only the
        # window-close operation is replaced by a signal to the inert child.
        folder = f.run(self.root / "recording", 1, "local", "localWarm")
        payload = proof.read(folder / "evidence.json")["payload"]
        f.logs(folder, payload, 10_000_000_000, 16_000_000_000)
        child = """import os, sys, time
from pathlib import Path
sys.stdout.buffer.write(Path("recording/victory.log").read_bytes())
sys.stdout.flush()
deadline = time.monotonic() + 10
while not Path("close").exists():
    if time.monotonic() >= deadline:
        sys.exit(3)
    time.sleep(.01)
Path("exit").write_text(str(os.getpid()))
"""
        cmd = dict(program=sys.executable, args=["-I", "-B", "-c", child], env={}, cwd=str(self.root))
        def close(pid, birth):
            self.assertFalse((self.root / "exit").exists())
            (self.root / "close").touch()
        with patch("__main__.idle"), patch("__main__.request_close", side_effect=close) as request:
            pid, birth, _, _ = run_process(self.root, cmd, "localWarm")
        request.assert_called_once_with(pid, birth)
        self.assertEqual((self.root / "exit").read_text(), str(pid))

    def test_spawn_race(self):
        cmd = dict(program=sys.executable, args=["-I", "-B", "-c", "print(123)"],
                   env={}, cwd=str(self.root))
        with patch("__main__.idle", side_effect=ValueError("active process")) as guard:
            with self.assertRaisesRegex(ValueError, "active process"):
                run_process(self.root, cmd, "localWarm")
            guard.assert_called_once_with("localWarm-spawn")
        self.assertEqual((self.root / "stdout.log").read_bytes(), b"")

    def test_job_timeout(self):
        class Busy:
            def QueryInformationJobObject(self, job, kind, data, size, returned):
                data[10] = 1
                return True
        with patch("time.monotonic", side_effect=[0, 6]):
            with self.assertRaises(PendingSession):
                wait_idle_job(Busy(), None)

SUMMARY = "timing mode=Full\nprepared 2/3 shaders (1 cached, 1 newly translated, 2 pipelines, 1 skipped)\n"

class Local(Offline):
    def setUp(self):
        super().setUp()
        self.base = self.root / "private"
        self.base.mkdir()
        self.old = self.root / "installed"
        self.zip = distribution(self.root / "dist")
        shutil.copytree(self.zip.parent / "vodka-win64", self.old)
        (self.old / "bindings.ini").write_text("custom")
        game = self.root / "game"
        game.mkdir()
        (game / GAME).write_bytes(b"inert")
        self.paths = dict(larpExe=str(self.old / "vodka.exe"), gameDir=str(game),
                          cacheDir=str(self.root / "cache"), dataDir=str(self.root / "data"), shaderReplace="")
        self.config = self.base / CONFIG
        self.original = b"\xef\xbb\xbf" + proof.canonical(dict(paths=self.paths, extra=[2**60 + 1, "\u03bb"])) + b"\r\n"
        self.config.write_bytes(self.original)
        self.out = self.root / "output.json"
        self.profile = self.root / "local.json"
        lock = dict(name="local", settings=f.settings())
        proof.atomic(self.profile, dict(lock, sha256=proof.digest(lock)))
        self.calls, self.steps = [], []
        self.failure = None
        self.plan = None
        self.summary = SUMMARY
        self.edit = False
        self.warm_loop = False
        self.mutate = lambda rows: None
        for name, value in dict(BASE=self.base, idle=self.guard, git=lambda *a: f.REV,
                                native=self.export, run_process=self.runner).items():
            mock = patch("__main__." + name, value)
            mock.start()
            self.addCleanup(mock.stop)

    def guard(self, phase):
        self.steps.append(phase)
        if phase == self.failure:
            raise ValueError("active process at " + phase)

    def export(self, args, **kwargs):
        exe, flag, base = args
        self.assertEqual(flag, "--playtest-plan")
        stage = exe.parent
        paths = proof.read(base / CONFIG)["paths"]
        game = Path(paths["gameDir"])
        def cmd(argv):
            return dict(program=paths["larpExe"], cwd=str(stage), args=argv, env=dict(
                LARP_GAME_DIR=str(game), LARP_CACHE_DIR=paths["cacheDir"], LARP_DATA_DIR=paths["dataDir"],
                LARP_SHADER_REPLACE=paths["shaderReplace"]))
        return proof.canonical(self.plan or dict(adapter="RTX 4080",
            prepare=cmd(["prepare-shaders", str(game), "--pipelines"]),
            localWarm=cmd(["run", str(game / GAME), "--execute"])))

    def runner(self, folder, cmd, kind):
        self.calls.append(kind)
        self.assertEqual(cmd["env"]["LARP_EVIDENCE_TELEMETRY"], "1")
        if self.edit:
            self.config.write_text('{"user":true}')
            raise ValueError("concurrent edit")
        if kind == "prepare":
            self.assertEqual(cmd["args"][-2:], ["--prepare-mode", "full"])
        else:
            self.assertEqual(cmd["args"][-1], "--execute")
        pkg = proof.read(folder.parent / JOURNAL)["package"]
        self.assertEqual(proof.read(cmd["env"]["LARP_EVIDENCE_INVENTORY"]), pkg)
        n = len(self.calls)
        src = f.run(self.root / ("recording-" + str(n)), n, "local", kind)
        p = proof.read(src / "evidence.json")["payload"]
        p["package"] = pkg
        f.logs(src, p, 10_000_000_000, 16_000_000_000)
        rows = [proof.loads(line.split(telemetry.MARKER, 1)[1]) for line in (src / "victory.log").read_text().splitlines()]
        if kind == "localWarm":
            self.mutate(rows)
        f.write_rows(folder, rows)
        log = folder / "victory.log"
        log.rename(folder / "stderr.log")
        (folder / "stdout.log").write_text(self.summary if kind == "prepare" else "")
        birth = fixture_birth(p["processStartUtc"]) + 9
        if kind == "localWarm" and self.warm_loop:
            def wait(handle, ms):
                self.assertEqual(handle, 88)
                if ms == 400:
                    self.steps.append("poll")
                    return _winapi.WAIT_TIMEOUT
                self.assertEqual(ms, 12000)
                self.steps.append("exit")
                return _winapi.WAIT_OBJECT_0
            def close(pid, created):
                self.assertEqual((pid, created), (p["pid"], birth))
                self.steps.append("close")
            with patch("_winapi.WaitForSingleObject", wait), patch("__main__.request_close", close), \
                    patch("time.monotonic", side_effect=[0, 1, 2]):
                wait_warm(88, p["pid"], birth, folder, startup_timeout=2, close_timeout=12)
        return p["pid"], birth, p["startedUtc"], p["endedUtc"]

    def execute(self, receipt=None, code=2):
        result = playtest("restore" if receipt else "stage", str(receipt or self.zip), str(self.out), str(self.profile))
        doc = proof.read(self.out)
        self.assertEqual((result, doc["exitCode"]), (code, code), doc["checks"])
        if not code:
            path = Path(doc["diagnostics"][0]["receipt"])
            cli("validate", self.out, "--root", path.parent, "--kind", "playtest")
            return path
        self.assertEqual(doc["checks"][0]["id"], "LOCAL")
        return doc

    def test_equal_but_wrong_profile(self):
        profile = self.root / "profile.json"
        proof.atomic(profile, f.profile())
        self.assertEqual(playtest("stage", str(self.zip), str(self.out), str(profile)), 2)
        self.assertIn("settings drift", str(proof.read(self.out)["checks"]))
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_missing_profile(self):
        self.assertEqual(playtest("stage", self.zip, self.out), 2)
        self.assertFalse(self.calls)
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_stage_drift(self):
        def drift(rows):
            rows[0]["settings"]["driver"] = "different"
            for row in rows[3:-1]:
                row["settingsSha256"] = proof.digest(rows[0]["settings"])
        self.mutate = drift
        self.assertIn("settings drift", str(self.execute()["checks"]))
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_stage_restore(self):
        self.warm_loop = True
        receipt = self.execute(code=0)
        i = self.steps.index("poll")
        self.assertEqual(self.steps[i:i+4], ["poll", "close", "exit", "localWarm-exit"])
        self.assertEqual(self.calls, ["prepare", "localWarm"])
        new = Path(proof.read(self.config)["paths"]["larpExe"])
        self.assertEqual(new.parent.parent, self.old.parent)
        self.assertEqual((new.parent / "bindings.ini").read_text(), "custom")
        self.assertEqual(proof.read(self.config)["extra"], proof.read(receipt.parent / BACKUP)["extra"])
        self.assertTrue(self.config.read_bytes().startswith(b"\xef\xbb\xbf"))
        self.execute(receipt, 0)
        self.assertEqual(self.config.read_bytes(), self.original)
        self.execute(receipt, 0)
        self.assertEqual(self.calls.count("localWarm"), 1)

    def test_lock(self):
        with lock(self.base):
            self.execute()
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_races(self):
        receipt = self.execute(code=0)
        steps = list(self.steps)
        self.execute(receipt, 0)
        for phase in steps:
            with self.subTest(phase=phase):
                self.failure = phase
                self.execute()
                self.assertEqual(self.config.read_bytes(), self.original)
        self.failure = None
        receipt = self.execute(code=0)
        for phase in ("restore", "restore-write", "restore-swap"):
            self.failure = phase
            before = self.config.read_bytes()
            self.execute(receipt)
            self.assertEqual(self.config.read_bytes(), before)

    def test_overlapping_edit(self):
        self.edit = True
        doc = self.execute()
        self.assertEqual(self.config.read_bytes(), b'{"user":true}')
        self.assertEqual(doc["payload"]["rollback"], "failed")
        self.assertIn("pendingRecovery", doc["diagnostics"][-1])
        backup = Path(doc["diagnostics"][-1]["pendingRecovery"]).parent / BACKUP
        self.assertIn(str(backup), doc["diagnostics"][-1]["reason"])
        self.assertEqual(backup.read_bytes(), self.original)

    def test_warm_telemetry_error(self):
        self.warm_loop = True
        for mutation in [lambda rows: rows[4].pop("qpcNs"), lambda rows: rows.insert(4, rows[3])]:
            self.steps.clear()
            self.mutate = mutation
            doc = self.execute()
            i = self.steps.index("poll")
            self.assertEqual(self.steps[i:i+4], ["poll", "close", "exit", "rollback"])
            self.assertEqual(doc["payload"]["rollback"], "restored")
            self.assertEqual(self.config.read_bytes(), self.original)

    def test_missing_effective_times_out_early(self):
        self.warm_loop = True
        self.mutate = lambda rows: rows.pop(0)
        doc = self.execute()
        i = self.steps.index("poll")
        self.assertEqual(self.steps[i:i+5], ["poll", "poll", "close", "exit", "rollback"])
        self.assertIn("missing effective telemetry", doc["checks"][0]["observed"])
        self.assertEqual(doc["payload"]["rollback"], "restored")
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_backup_write_failure(self):
        with patch("__main__.durable", side_effect=OSError("backup write failed")):
            doc = self.execute()
        self.assertIn("backup write failed", doc["checks"][0]["observed"])
        self.assertFalse(self.calls)
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_report_write_failure(self):
        self.mutate = lambda rows: self.out.mkdir()
        self.assertEqual(terminal(lambda *args: playtest("stage", self.zip, self.out, self.profile)), 2)
        self.assertTrue(self.out.is_dir())
        self.assertIn("restored", self.steps)
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_conflicting_replacement(self):
        extra = self.old / "shader-replace/nvidia-od/custom.dxil"
        extra.write_bytes(b"custom")
        doc = self.execute()
        self.assertIn("nvidia-od/custom.dxil", doc["checks"][0]["observed"])
        self.assertFalse(self.calls)
        self.assertEqual(extra.read_bytes(), b"custom")
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_restore_identity(self):
        receipt = self.execute(code=0)
        journal = proof.read(receipt)
        for file in [receipt.parent / BACKUP, self.old / "vodka.exe", self.old / "shader-replace" / SHADOW,
                     Path(journal["new"]), self.config]:
            original = file.read_bytes()
            file.write_bytes(original + b"x")
            before = self.config.read_bytes()
            self.execute(receipt)
            self.assertEqual(self.config.read_bytes(), before)
            file.write_bytes(original)
        self.execute(receipt, 0)
        (self.old / "vodka.exe").unlink()
        self.execute(receipt)

    def test_interrupted_swap(self):
        original = os.replace
        def interrupt(a, b):
            if b == self.config:
                raise PermissionError("locked")
            original(a, b)
        with patch("os.replace", interrupt):
            self.execute()
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_preparation(self):
        for bad in ["mode=Full\nprepared 0/0 shaders", SUMMARY.replace("2 pipelines", "0 pipelines"),
                    SUMMARY.replace("1 skipped", "0 skipped"), SUMMARY.replace("Full", "Fast"),
                    SUMMARY + "1 pipeline checks failed", SUMMARY + "1 pipeline checks deferred",
                    SUMMARY + "replacement_refused=1", SUMMARY + "shader_store_failures=1"]:
            self.summary = bad
            self.execute()
            self.assertEqual(self.config.read_bytes(), self.original)
        self.assertNotIn("localWarm", self.calls)

    def test_drain(self):
        for mutate in [lambda r: r.pop(1), lambda r: r.__delitem__(slice(4, -1)),
                       lambda r: r[4].update(present=r[3]["present"]),
                       lambda r: r[4].update(qpcNs=r[3]["qpcNs"] + 2_000_000_000),
                       lambda r: r[5].update(late_work=1), lambda r: r[5].update(pending_writes=1),
                       lambda r: r[5].update(making=1), lambda r: r[5].update(waiting=1),
                       lambda r: r[5].update(listing=1), lambda r: r[5].update(shader_misses=1),
                       lambda r: r[5].update(replacement_refused=1), lambda r: r[5].update(frames=0),
                       lambda r: r.__delitem__(slice(8, -1))]:
            self.mutate = mutate
            self.execute()
            self.assertEqual(self.config.read_bytes(), self.original)

    def test_plan(self):
        self.plan = dict(adapter="wrong")
        self.execute()
        self.assertFalse(self.calls)
        self.assertEqual(self.config.read_bytes(), self.original)

    def test_helper_active(self):
        def worker(phase):
            if phase == "prepare-finished" or phase == "rollback":
                raise ValueError("active helper")
        with patch("__main__.idle", worker):
            doc = self.execute()
        self.assertEqual(doc["payload"]["rollback"], "failed")
        self.assertEqual(self.calls, ["prepare"])
        self.execute(Path(doc["diagnostics"][0]["receipt"]), 0)

    def test_binding(self):
        for shell in ["powershell.exe", shutil.which("pwsh.exe")]:
            if not shell:
                continue
            for flag in ["--restore", "-Restore"]:
                args = [shell, "-NoProfile", "-File", SCRIPTS / "stage-playtest.ps1",
                        flag, self.root / JOURNAL, "-JsonOut", self.out]
                self.out.unlink(missing_ok=True)
                result = subprocess.run(args, capture_output=True)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertEqual(proof.read(self.out)["payload"]["operation"], "restore")

unittest.main(argv=["stage-playtest"], verbosity=2)
'@
Invoke-Proof $stageAdapter ($fixtureAdapter + [Environment]::NewLine + $stageTests)
