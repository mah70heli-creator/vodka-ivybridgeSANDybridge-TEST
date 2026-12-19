#requires -Version 5.1
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\..\release-check.ps1"

$fixtureAdapter = @'
import unittest
from unittest.mock import patch
sys.path.insert(0, str(SCRIPTS / "tests/evidence"))
import make_fixture as f
CASES = {x["id"]: x for x in proof.read(Path(f.__file__).with_name("cases.json"))}
ID = "aaaaaaaaaaaa-20261216112233"
SHADOW = "191ecaed66eea3b1.compute.dxil"

def pack(dist):
    root = dist / "vodka-win64"
    with zipfile.ZipFile(dist / ZIP, "w") as archive:
        for file in proof.tree(root):
            archive.write(file, file.relative_to(root).as_posix())
    (dist / "SHA256SUMS.txt").write_text("".join(
        f"{proof.sha(dist / name)}  {name}\n" for name in (ZIP, SETUP)), "ascii")
    return dist / ZIP

def distribution(dist):
    root = dist / "vodka-win64"
    dist.mkdir()
    f.package(root)
    for name in STATIC:
        path = root / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(b"fixture")
    for name in TOOLS:
        (root / name).write_bytes(("inert VODKA-BUILD-ID:" + ID + ";").encode())
    for name in ["base.dxil", "nvidia-od/test.dxil"]:
        path = root / "shader-replace" / name
        path.rename(path.with_name(SHADOW))
    (dist / SETUP).write_bytes(b"mock")
    return pack(dist)

class Offline(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="lane B ", dir=os.environ["TEMP"])
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.assertEqual(self.root.parent, Path(os.environ["TEMP"]))
        lock = f.synthetic()
        lock.start()
        self.addCleanup(lock.stop)
'@

$releaseTests = @'
class Release(Offline):
    def test_clean_build_log(self):
        pkg = dict(version="0.7.8", buildId=ID)
        good = ("warning: unused import\nDoc-tests: skipped\n"
                "test result: ok. 5 passed; 0 failed; 2 ignored;\n"
                f"Wrote portable and SHA256SUMS.txt: v0.7.8, build {ID} (5 shader files).\n")
        clean_build_log(good, pkg)
        for bad in ["-AllowDirty", "-SkipBuild", "dirty checkout", "The checkout has uncommitted changes",
                    "error[E0308]: mismatched types", "Build failed", "failed with exit code 2",
                    "test result: FAILED", "checkout is dirty", "exitCode=1"]:
            with self.subTest(marker=bad), self.assertRaisesRegex(ValueError, "build log"):
                clean_build_log(good + bad, pkg)
        with self.assertRaises(ValueError):
            clean_build_log(good.replace(ID, "other"), pkg)

    def test_suite_environment(self):
        key = "VODKA_SHADER_REPLACE_DIR"
        logs = ["test result: ok. 3 passed;", "Release packaging checks passed.", "get-runtimes tests passed."]
        with patch.dict(os.environ, {key: "inherited"}), patch("__main__.native", side_effect=logs) as run, \
                patch("__main__.cargo_suite") as suite:
            tests(self.root, [])
            self.assertEqual(os.environ[key], "inherited")
        self.assertEqual(run.call_count, 3)
        for call in run.call_args_list:
            self.assertNotIn(key, call.kwargs["env"])
        self.assertEqual(suite.call_count, 4)
        for call in suite.call_args_list:
            name, _, _, env, _ = call.args
            if name == "v072_cache_compat":
                self.assertEqual(env[key], str(self.root / "vodka-win64/shader-replace"))
            else:
                self.assertNotIn(key, env)

    def test_release_failures_name_check(self):
        dist = self.root / "dist"
        archive = distribution(dist)
        tree = dist / "vodka-win64"
        for name in ("README.md", "CHANGELOG.md", "LICENSE"):
            shutil.copyfile(REPO / name, tree / name)
        pack(dist)
        pkg = inspect_package(archive, f.REV, "0.7.8", True)
        def ref(path):
            return proof.reference(self.root, path.relative_to(self.root).as_posix(), path.name)
        def recording(n, mode, lazy=False):
            folder = f.run(self.root / str(n), n, "local", mode, lazy=lazy)
            doc = proof.read(folder / "evidence.json")
            doc["payload"]["package"] = pkg
            f.logs(folder, doc["payload"], 10_000_000_000, 16_000_000_000)
            if mode == "prepare":
                (folder / "stdout.log").write_text(
                    "mode=Full\nprepared 2/3 shaders (1 cached, 1 newly translated, 2 pipelines, 1 skipped)")
            f.rehash(folder, doc)
            return ref(folder / "evidence.json")
        placeholder = ref(dist / SETUP)
        prep = recording(1, "prepare")
        prime = recording(2, "prime")
        pair = dict(prime=prime, restart=prime)
        payload = dict(package=pkg, profileLock=f.profile(), zip=ref(archive), setup=placeholder, checksums=ref(dist / "SHA256SUMS.txt"),
                       build=placeholder, prepare=prep, restarts=[pair], prologue=placeholder,
                       comparisons=[placeholder, placeholder], reviews=[placeholder])
        evidence, out = self.root / "input.json", self.root / "release.json"
        def rejected(check):
            proof.atomic(evidence, proof.envelope("releaseInput", payload, []))
            with patch("__main__.versions"), patch("__main__.provenance", return_value=(pkg, None)), \
                    patch("__main__.installer"), patch("__main__.translation"):
                code = release(dist, evidence, out)
            doc = proof.read(out)
            self.assertEqual((code, doc["exitCode"], doc["verdict"]), (2, 2, "INVALID"))
            self.assertEqual(doc["reasons"], ["release/" + check], doc["checks"])
            self.assertEqual(doc["checks"][-1]["id"], check)
        for file in (archive, tree / "vodka.exe", tree / "shader-replace/nvidia-od" / SHADOW):
            original = file.read_bytes()
            file.write_bytes(original + b"x")
            rejected(CASES["REBUILD"]["reason"])
            file.write_bytes(original)
        rejected(CASES["RESTART"]["reason"])
        pair.update(prime=recording(4, "prime", True), restart=recording(5, "restart", True))
        rejected("RESTART")
        self.assertIn("eager", proof.read(out)["checks"][-1]["observed"])
        pair.update(prime=prime, restart=recording(3, "restart"))
        rejected("PROLOGUE")  # A valid eager pair reaches the next gate.

    def test_gate_partial_handoff(self):
        for mask in range(1, 7):
            args = ["powershell.exe", "-NoProfile", "-File", SCRIPTS / "verify-release-gate.ps1", "-DryRun"]
            for bit, flag in enumerate(["-Dist", "-Evidence", "-JsonOut"]):
                if mask & (1 << bit):
                    args.extend([flag, "fixture"])
            result = subprocess.run(args, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"-Dist, -Evidence and -JsonOut together", result.stderr)

    def test_installer(self):
        nsis = shutil.which("makensis.exe") or Path(os.environ["ProgramFiles(x86)"]) / "NSIS/makensis.exe"
        if not Path(nsis).is_file() or not shutil.which("7z"):
            self.skipTest("requires NSIS and 7-Zip")
        dist = self.root / "dist"
        archive = distribution(dist)
        inc = dist / "delete.nsh"
        inc.write_text('Delete "$INSTDIR\\vodka.exe"\n')
        icon = REPO / "launcher/src-tauri/icons/icon.ico"
        native([nsis, "/V2", "/DVERSION=0.7.8", f"/DPAYLOAD={dist / 'vodka-win64'}",
                f"/DICON={icon}", f"/DOUTFILE={dist / SETUP}", f"/DUNINSTALL_FILES={inc}",
                SCRIPTS / "vodka-setup.nsi"], cwd=dist)
        pack(dist)
        installer(dist, inspect_package(archive, f.REV, "0.7.8", True))
        (dist / "vodka-win64/LICENSE").write_text("rebuilt")
        pack(dist)
        with self.assertRaises(ValueError):
            installer(dist, inspect_package(archive, f.REV, "0.7.8", True))

    def test_full_preparation(self):
        folder = f.run(self.root / "prepare", 1, "local", "prepare")
        file = folder / "evidence.json"
        pkg = proof.read(file)["payload"]["package"]
        summary = "mode=Full\nprepared 2/3 shaders (1 cached, 1 newly translated, 2 pipelines, 1 skipped)"
        (folder / "stdout.log").write_text(summary)
        f.rehash(folder)
        preparation(file, pkg)
        (folder / "stdout.log").write_text(summary.replace("Full", "Fast"))
        f.rehash(folder)
        with self.assertRaises(ValueError):
            preparation(file, pkg)

    def test_prologue(self):
        for n, rain in enumerate(["off", "on"], 1):
            folder = f.run(self.root / rain, n, "B", "prologue")
            doc = proof.read(folder / "evidence.json")
            p = doc["payload"]
            p["cacheInstanceId"] = f.uid(n)
            p["settings"]["weather"] = rain
            p["settingsSha256"] = proof.digest(p["settings"])
            f.logs(folder, p, 20_000_000_000, 140_000_000_000)
            rows = [proof.loads(line.split(telemetry.MARKER, 1)[1])
                    for line in (folder / "victory.log").read_text().splitlines()]
            for row in rows:
                stamp = proof.timestamp(row["utc"]) + datetime.timedelta(seconds=15)
                row.update(utc=stamp.isoformat().replace("+00:00", "Z"), gpuPercent=80)
            f.write_rows(folder, rows)
            f.rehash(folder, doc)
        shutil.copytree(self.root / "off", folder / "off")
        doc["artifacts"].append(proof.reference(folder, "off/evidence.json", "rainControl"))
        f.rehash(folder, doc)
        for gpu, code in [(76, 0), (75, 1)]:
            for row in rows:
                row["gpuPercent"] = gpu
            f.write_rows(folder, rows)
            f.rehash(folder)
            checks = []
            prologue(folder / "evidence.json", p["package"], checks)
            self.assertEqual(proof.reduce_checks(checks)["exitCode"], code)

    def test_manifests(self):
        version = "0.7.8-rc.1"
        for name, package in MANIFESTS.items():
            path = self.root / name
            path.parent.mkdir(exist_ok=True, parents=True)
            if package:
                prefix = ('[[package]]\nname="other"\nversion="0.7.8-rc.1"\n[[package]]'
                          if name.endswith("lock") else '[dependencies]\nother="0.7.8-rc.1"\n[package]')
                path.write_text(f'{prefix}\nname="{package}"\nversion="{version}"')
            else:
                proof.atomic(path, dict(version=version))
        changelog = self.root / "CHANGELOG.md"
        changelog.write_text("## 0.7.8 - current\n## 0.7.7 - old \u2014\n", "utf-8")
        versions(self.root, version)
        for name in [*MANIFESTS, "CHANGELOG.md"]:
            with self.subTest(name=name):
                path = self.root / name
                original = path.read_bytes()
                path.write_bytes(original.replace(b"0.7.8", b"0.7.9"))
                with self.assertRaisesRegex(ValueError, re.escape(name)):
                    versions(self.root, version)
                path.write_bytes(original)
        for bad in ["\u2014", "G" + "TA6", "g" + "ta_VI", "grand\u2011" + "theft", "g" + "ta vi"]:
            with self.assertRaises(ValueError):
                hygiene(bad, "test")

    def test_package(self):
        dist = self.root / "dist"
        path = distribution(dist)
        def inspect():
            return inspect_package(path, f.REV, "0.7.8", True)
        original = inspect()
        folder = dist / "vodka-win64"
        sumsfile = dist / "SHA256SUMS.txt"
        correct = sumsfile.read_bytes()
        for bad in [correct + correct, correct.splitlines()[0], correct + b"extra\n", b"0"*64 + correct[64:]]:
            sumsfile.write_bytes(bad)
            with self.assertRaises(ValueError):
                inspect()
        sumsfile.write_bytes(correct)
        for name in [*TOOLS, "shader-replace/nvidia-od/" + SHADOW]:
            file = folder / name
            data = file.read_bytes()
            file.write_bytes(bytes([data[0] ^ 1]) + data[1:])
            with self.assertRaises(ValueError):
                inspect()
            pack(dist)
            self.assertNotEqual(inspect()["payloadSha256"], original["payloadSha256"])
            with self.assertRaises(ValueError):
                proof.verify_package(original, path)
            file.write_bytes(data)
            pack(dist)
        (folder / "secret.ini").write_text("fixture")
        pack(dist)
        with self.assertRaises(ValueError):
            inspect()
        self.assertEqual(CASES["REBUILD"]["exitCode"], 2)

    def test_markers(self):
        marker = b"VODKA-BUILD-ID:" + ID.encode() + b";"
        self.assertEqual(build_id(marker * 2), ID)
        for bad in [marker[:-1], marker + marker.replace(b"aa", b"ab"), b"fixture"]:
            with self.assertRaises(ValueError):
                build_id(bad)

    def test_cargo(self):
        for label, wanted in [("vendor", VENDOR), ("v072_cache_compat", PINS), ("shader_cache", CACHE), ("key", KEY)]:
            listing = "".join(n + ": test\n" for n in wanted)
            out = "".join("test " + n + " ... ok\n" for n in wanted)
            out += f"test result: ok. {len(wanted)} passed; 0 failed; 0 ignored;"
            for names, log in [(listing, out), ("", out), (listing, out.replace("ok", "ignored", 1)),
                               (listing, out.replace(wanted[-1], "wrong")), (listing, "")]:
                with patch("__main__.native", side_effect=[names, log]):
                    if (names, log) == (listing, out):
                        self.assertEqual(cargo_suite(label, [], wanted, {})["executed"], len(wanted))
                    else:
                        with self.assertRaises(ValueError):
                            cargo_suite(label, [], wanted, {})
        self.assertEqual(len(PINS), 5)
        with patch("__main__.native", return_value=""):
            with self.assertRaises(ValueError):
                cargo_suite("v072_cache_compat", [], PINS, {})

    def test_restart(self):
        for lazy in (False, True):
            a, b = [f.run(self.root / str(lazy) / mode, i, "local", mode, lazy=lazy) / "evidence.json"
                    for i, mode in enumerate(["prime", "restart"], 1)]
            cli("restart", a, b)
            with self.assertRaises(ValueError):
                cli("restart", a, a)
            log = b.parent / "victory.log"
            data = log.read_bytes()
            for old, new in ([(b'"disk_loaded":3', b'"disk_loaded":0,"loaded_with_blob":5')] if lazy else [
                    (b'"current"', b'"stale"'), (b'"manifest_skipped":1', b'"manifest_skipped":0')]) + [
                    (b'"shader_misses":0', b'"shader_misses":1'), (b'"profileHit":true', b'"profileHit":false')]:
                log.write_bytes(data.replace(old, new))
                f.rehash(b.parent)
                with self.assertRaises(ValueError):
                    cli("restart", a, b)
        self.assertEqual(CASES["RESTART"]["exitCode"], 2)

    def test_comparison_replay(self):
        p = dict(comparisons=[], reviews=[])
        for i, track in enumerate(("vodka-gate", "vodka-rain-gate")):
            a, b = [f.run(self.root / (track + role), n + i * 2, role, track=track)
                    for n, role in enumerate(("A", "B"), 1)]
            doc = f.cmp.compare(a, b, root=self.root)
            name = track + ".json"
            proof.atomic(self.root / name, doc)
            p["comparisons"].append(proof.reference(self.root, name, "comparison"))
        p["package"] = f.package(self.root / "pkg-b", "b")
        checks = []
        comparisons(self.root, p, f.package(self.root / "pkg-a"), checks)
        self.assertEqual(proof.reduce_checks(checks)["exitCode"], CASES["VISUAL"]["exitCode"])
        (b / "victory.log").write_bytes(b"tampered")
        with self.assertRaises(ValueError):
            comparisons(self.root, p, f.package(self.root / "pkg-a"), [])

    def test_terminal(self):
        evidence, out = self.root / "input.json", self.root / "output.json"
        evidence.write_text('{"kind":"wrong","kind":1}')
        args = ["powershell.exe", "-NoProfile", "-File", SCRIPTS / "release-check.ps1",
                "-Dist", self.root / "dist", "-Evidence", evidence, "-JsonOut", out]
        self.assertEqual(subprocess.run(args, capture_output=True).returncode, 2)
        doc = proof.read(out)
        self.assertEqual(doc["verdict"], "INVALID")
        self.assertEqual(doc["reasons"], ["release/INPUT"])
        out.unlink()
        out.mkdir()
        failure = subprocess.run(args, capture_output=True)
        self.assertEqual(failure.returncode, 2)
        self.assertNotIn(b"PASS", failure.stdout)

    def test_verdict(self):
        for status, code in [("fail", 1), ("review", 3), ("unverified", 2)]:
            out = self.root / "out.json"
            payload = dict(mode="release", package=None, inputSha256=None, tests=[])
            self.assertEqual(publish("release", CLI, out, payload, [proof.check("case", "release", status)]), code)
            self.assertEqual(proof.read(out)["exitCode"], code)

unittest.main(argv=["release-check"], verbosity=2)
'@

if ($MyInvocation.InvocationName -ne '.') {
    & powershell.exe -NoProfile -File "$PSScriptRoot\collect-release-evidence.ps1"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Invoke-Proof $releaseAdapter ($fixtureAdapter + [Environment]::NewLine + $releaseTests)
}
