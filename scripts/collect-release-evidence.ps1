#requires -Version 5.1
param([string]$CollectPlan, [string]$Resume, [string]$Dist, [string]$Profile, [string]$JsonOut)
$ErrorActionPreference = 'Stop'
Import-Module "$PSScriptRoot\lib\Proof.psm1" -Force

function Get-CollectionAdapter {
    # Keep the imported parameter blocks local to this function.
    . "$PSScriptRoot\stage-playtest.ps1"
    . "$PSScriptRoot\release-check.ps1"
    return $stageAdapter + [Environment]::NewLine + $releaseAdapter
}

$collector = @'
import review
cmp = importlib.import_module("compare-virage-runs")
TRACKS = ("vodka-gate", "vodka-rain-gate")
COLLECTOR = SCRIPTS / "collect-release-evidence.ps1"
PRIVATE_DRIVE = "F:"

def tool_identity():
    names = ("virage/run-vodka-virage.ps1", "virage/visual-probe.py", "virage/record-session.py",
             "virage/compare-virage-runs.py", "virage/review.py", "virage/tracks.lock.json",
             "virage/budgets.v1.json", "visual_compare.py", "lib/Proof.psm1", "evidence/proof.py",
             "evidence/v1.schema.json", "evidence/telemetry.py", "stage-playtest.ps1",
             "release-check.ps1", COLLECTOR.name)
    return dict(revision=git("rev-parse", "HEAD"), tools={str(SCRIPTS / n): proof.sha(SCRIPTS / n) for n in names})

def title_settings_files(root):
    files = {}
    for name in ("settings.ini", "storage/settings"):
        path = full_path(root / name)
        if not path.exists():
            continue
        require(name != "settings.ini" or path.is_file(), "expected settings.ini file")
        for item in proof.tree(path) if path.is_dir() else [path]:
            rel = item.relative_to(root).as_posix()
            files[rel] = proof.sha(proof.local(root, rel))
    require(files, "missing title settings")
    return files

def seed_title(data, save, settings, frozen, checkpoint):
    title = data / save.name
    seeds = []
    if checkpoint:
        # Never mix checkpoint preferences with the frozen title settings.
        seeds = [copy_seed(save / "saves", title / "saves"),
                 copy_seed(save / "storage", title / "storage", exclude="settings")]
    for name in frozen:
        target = title / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(proof.local(settings, name), target)
    require(title_settings_files(title) == frozen == title_settings_files(settings), "title settings seed drift")
    return seeds

def release_runs(root, stage, plan, pkg, lock, frozen):
    exe = stage / "vodka.exe"
    game, seed, save = (full_path(plan[k]) for k in ("game", "cache", "prologue"))
    require(game.name.lower() == GAME and game.is_file() and save.name == "7952987A", "game or checkpoint")
    settings = full_path(plan["settings"])
    mods = root / "empty-mods"
    mods.mkdir()
    def verify():
        proof.verify_package(pkg, exe.parent)
        require(not list(mods.iterdir()), "unexpected mods")

    checkpoint_seed = None
    def record(folder, cache, kind, tx, weather=None):
        nonlocal checkpoint_seed
        folder.mkdir(parents=True, exist_ok=True)
        data = folder / "data"
        checkpoint = seed_title(data, save, settings, frozen, kind != "prepare")
        if checkpoint:
            if checkpoint_seed is None:
                checkpoint_seed = checkpoint
            require(checkpoint == checkpoint_seed, "checkpoint seed drift")
        env = dict(proof.profile_env(lock), LARP_EVIDENCE_INVENTORY=str(root / "B.json"),
                   LARP_GAME_DIR=str(game.parent), LARP_DATA_DIR=str(data),
                   LARP_CACHE_DIR=str(cache), LARP_MODS_DIR=str(mods),
                   LARP_DLSS_PATH=str(full_path(plan["runtime"])), LARP_SHADER_REPLACE=str(exe.parent / "shader-replace"))
        if kind == "restart":
            env["LARP_EVIDENCE_TEST_SOURCE_FALLBACK"] = "1"
        if weather:
            env["LARP_RAIN_FIX"] = "1" if weather == "on" else "0"
        args = (["prepare-shaders", str(game.parent), "--prepare-mode", "full"] if kind == "prepare"
                else ["run", str(game), "--execute"])
        cmd = dict(program=str(exe), cwd=str(exe.parent), args=args, env=env)
        collect(folder, {"adapter": lock["settings"]["adapter"], "release": True, kind: cmd}, kind, pkg, tx, verify)
        verify()
        path = folder / "evidence.json"
        doc = cli("validate", path, "--kind", "run")
        proof.check_profile(lock, doc["payload"]["settings"], weather)
        return path

    warm = root / "warm"
    cache = warm / "cache"
    cache_seed = copy_seed(seed, cache)
    tx = str(uuid.uuid4())
    prep = record(warm / "prepare", cache, "prepare", tx)
    preparation(prep, pkg)
    prime = record(warm / "prime", cache, "prime", tx)
    restart = record(warm / "restart", cache, "restart", tx)
    telemetry.restart(prime, restart, pkg)
    on = root / "prologue"
    for weather, folder in (("off", on / "control"), ("on", on)):
        cache = folder / "cache"
        require(copy_seed(seed, cache) == cache_seed, "cache seed drift")
        path = record(folder, cache, "prologue", str(uuid.uuid4()), weather)
        if weather == "off":
            control = private_ref(on, path, "rainControl")
    doc = proof.read(path)
    doc["artifacts"].append(control)
    proof.atomic(path, doc)
    return dict(prepare=private_ref(root, prep, "prepare"), prologue=private_ref(root, path, "prologue"),
                restarts=[dict(prime=private_ref(root, prime, "prime"), restart=private_ref(root, restart, "restart"))])

def virage_run(root, plan, stage, role, track, visual):
    runs = root / (track + ("-visual-" if visual else "-scored-") + role)
    require(not runs.exists(), "reused run destination")
    args = ["powershell.exe", "-NoProfile", "-NonInteractive", "-File", SCRIPTS / "virage/run-vodka-virage.ps1",
            "-Executable", stage / "vodka.exe", "-Role", role, "-Track", track, "-RunsDir", runs,
            "-Profile", root / "profile.json", "-Inventory", root / ("B.json" if role == "B" else "A.json"),
            "-RuntimeSha256", plan["runtimeSha256"]]
    for flag, key in (("GameExe", "game"), ("SuiteRoot", "suite"), ("VirageDir", "virage"),
                      ("CacheDir", "cache"), ("TitleSettingsDir", "settings"), ("DlssDir", "runtime")):
        args.extend(["-" + flag, full_path(plan[key])])
    native(args + (["-CaptureVisuals", "-CaptureVideo"] if visual else []), timeout=2400)
    path, = runs.glob("*/*/evidence.json")
    return proof.plain(path).parent

def build_inputs(root, dist, plan, lock, head):
    version = tomllib.loads((REPO / "apps/larp/Cargo.toml").read_text("utf-8"))["package"]["version"]
    pkg = inspect_package(dist / ZIP, head, version, True)
    baseline = proof.read(full_path(plan["baselineInventory"]))
    proof.verify_package(baseline, full_path(plan["baselineStage"]))
    proof.atomic(root / "A.json", baseline)
    proof.atomic(root / "B.json", pkg)
    def copy(path, name, role):
        dest = root / name
        shutil.copyfile(proof.plain(path), dest)
        require(proof.sha(path) == proof.sha(dest), "copy drift")
        return private_ref(root, dest, role)
    build = dict(base=baseline["revision"], tag="v" + version, package=pkg, baseline=baseline,
                 argv=plan["buildArgv"], exitCode=plan["buildExitCode"])
    for key, name in (("log", "build.log"), ("notes", "notes.md"), ("manifest", "manifest.txt")):
        build[key] = copy(full_path(plan[key]), name, key)
    path = root / "build.json"
    proof.atomic(path, build)
    provenance(path, pkg)
    p = dict(package=pkg, profileLock=lock, build=private_ref(root, path, "build"))
    for key, name in (("zip", ZIP), ("setup", SETUP), ("checksums", "SHA256SUMS.txt")):
        p[key] = copy(dist / name, name, key)
    return p

def gather(root, dist, plan, lock):
    idle("release-collect")
    tools = tool_identity()
    proof.atomic(root / "tools.json", tools)
    proof.atomic(root / "profile.json", lock)
    p = build_inputs(root, dist, plan, lock, tools["revision"])
    probe = importlib.import_module("visual-probe")
    probe.verify_suite(full_path(plan["suite"]), full_path(plan["virage"]))
    require(probe.tree_hash(full_path(plan["runtime"])) == plan["runtimeSha256"], "runtime drift")
    candidate = root / "candidate"
    copy_seed(dist / "vodka-win64", candidate)
    proof.verify_package(p["package"], candidate)
    settings = full_path(plan["settings"])
    frozen = title_settings_files(settings)
    p.update(release_runs(root, candidate, plan, p["package"], lock, frozen))
    checks = []
    prologue(proof.verify(root, p["prologue"]), p["package"], checks)
    runs = {}
    for visual in (False, True):
        for suite in TRACKS:
            track = "vodka-visual-all-zones" if visual and suite == TRACKS[0] else suite
            for role in (("A", "A2", "B") if visual else ("A", "B")):
                stage = candidate if role == "B" else full_path(plan["baselineStage"])
                require(title_settings_files(settings) == frozen, "title settings seed drift")
                folder = virage_run(root, plan, stage, role, track, visual)
                runs.setdefault(suite, []).append(folder)
    bundles = {}
    for suite, paths in runs.items():
        bundle = root / (suite + "-bundle.json")
        proof.atomic(bundle, review.collect(paths, bundle, cmp))
        bundles[suite] = private_ref(root, bundle, "bundle")
        report = cmp.compare(*paths[:2], root=root)
        proof.atomic(root / (suite + "-pending.json"), report)
        checks.extend(report["checks"])
    require(tool_identity() == tools, "collector changed")
    session = root / "session.json"
    proof.atomic(session, dict(inputs=p, bundles=bundles, tools=private_ref(root, root / "tools.json", "tools")))
    print("Session", session, "-Resume", proof.sha(session), flush=True)
    result = proof.reduce_checks(checks)
    print(result["verdict"], *result["reasons"], flush=True)
    return result["exitCode"]

def resume_release(root, dist, output, profile, digest):
    session = proof.local(root, "session.json")
    require(proof.sha(session) == digest, "stale session")
    saved = proof.read(session)
    require(proof.read(proof.verify(root, saved["tools"])) == tool_identity(), "stale collector")
    p = saved["inputs"]
    require(p["profileLock"] == proof.read(profile), "stale requested profile")
    require(inspect_package(dist / ZIP, p["package"]["revision"], p["package"]["version"], True) == p["package"],
            "stale distribution")
    for key in ("build", "zip", "setup", "checksums", "prepare", "prologue"):
        proof.verify(root, p[key])
    preparation(proof.verify(root, p["prepare"]), p["package"])
    for pair in p["restarts"]:
        telemetry.restart(proof.verify(root, pair["prime"]), proof.verify(root, pair["restart"]), p["package"])
    p.update(comparisons=[], reviews=[])
    checks = []
    prologue(proof.verify(root, p["prologue"]), p["package"], checks)
    for suite in TRACKS:
        unsigned = proof.verify(root, saved["bundles"][suite])
        bundle = proof.validate(proof.read(unsigned), root, "review")
        decision = root / (suite + "-review.json")
        if decision.exists() or decision.is_symlink():
            signed = proof.validate(proof.read(proof.plain(decision)), root, "review")
            require(signed["id"] == bundle["id"] and signed["payload"]["bundleSha256"] ==
                    bundle["payload"]["bundleSha256"], "review for another bundle")
            p["reviews"].append(private_ref(root, decision, "review"))
        else:
            require(review.replay(bundle, root, cmp) == "review", "invalid pending review")
            decision = None
        files = {r["role"]: proof.verify(root, r).parent for r in bundle["artifacts"]
                 if r["role"] in ("baseline", "candidate")}
        report = cmp.compare(files["baseline"], files["candidate"], decision, root)
        path = root / (suite + "-comparison.json")
        proof.atomic(path, report)
        p["comparisons"].append(private_ref(root, path, "comparison"))
        checks.extend(report["checks"])
    proof.check_release_profiles(root, p)
    result = proof.reduce_checks(checks)
    if result["exitCode"]:
        print(result["verdict"], *result["reasons"], flush=True)
        return result["exitCode"]
    evidence = root / "release-input.json"
    doc = proof.validate(proof.envelope("releaseInput", p, [], COLLECTOR), root)
    proof.atomic(evidence, doc)
    return release(dist, evidence, output, profile)

def collection(action, source, dist, profile, output):
    dist, profile, output = map(full_path, (dist, profile, output))
    root = output.parent
    require(root.drive.upper() == PRIVATE_DRIVE and not root.is_relative_to(REPO) and
            not root.is_relative_to(dist) and output.name == "release.json", "private release.json required")
    if action == "resume" and output.exists():
        report_path(output, [dist, profile], "release").unlink()
    lock = proof.read(profile)
    proof.profile_settings(lock)
    if action == "collect":
        plan = proof.read(full_path(source))
        for key in ("game", "cache", "settings", "suite", "virage", "runtime", "baselineStage",
                    "baselineInventory", "prologue", "log", "notes", "manifest"):
            path = full_path(plan[key])
            require(Path(plan[key]).is_absolute() and not root.is_relative_to(path), "unsafe plan path " + key)
        root.mkdir(parents=True)
        return gather(root, dist, plan, lock)
    require(action == "resume", "supply exactly one operation")
    return resume_release(root, dist, output, profile, source)
'@

if ($MyInvocation.InvocationName -ne '.') {
    if ($args.Count -or [string]::IsNullOrWhiteSpace($Dist) -or [string]::IsNullOrWhiteSpace($Profile) -or
        [string]::IsNullOrWhiteSpace($JsonOut) -or
        ([string]::IsNullOrWhiteSpace($CollectPlan) -eq [string]::IsNullOrWhiteSpace($Resume))) {
        [Console]::Error.WriteLine('Supply -Dist, -Profile, -JsonOut and exactly one of -CollectPlan or -Resume.')
        exit 2
    }
    $action = if (-not [string]::IsNullOrWhiteSpace($CollectPlan)) { 'collect' } else { 'resume' }
    $source = if ($action -eq "collect") { $CollectPlan } else { $Resume }
    Invoke-Proof ((Get-CollectionAdapter) + [Environment]::NewLine + $collector) 'sys.exit(terminal(collection))' @($action,$source,$Dist,$Profile,$JsonOut)
}
