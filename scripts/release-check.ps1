#requires -Version 5.1
<#
.SYNOPSIS
Verify a clean candidate and an existing v1 releaseInput. Never launches the title.
.DESCRIPTION
Keep the input and its references below the output's parent. The build reference
is a JSON record with base (shipped SHA), tag, package, baseline (v1 packages),
argv (starting scripts/build-release.ps1), exitCode, log, notes and manifest
(v1 references relative to the record). For -Toolchain or -PgoProfdata the
verified log must include the packager's Runtime build inputs record, including
the profile SHA-256 when used. The manifest is the checked private
shader-manifest inventory. The prologue run includes a rainControl reference to
the independent rain-off run. Both include GPU percent in their exact samples.
.EXAMPLE
.\scripts\release-check.ps1 -Dist dist -Evidence release-input.json -Profile profile.json -JsonOut release.json
#>
param([string]$Dist, [string]$Evidence, [string]$JsonOut, [string]$Profile)
$ErrorActionPreference = 'Stop'
Import-Module "$PSScriptRoot\lib\Proof.psm1" -Force

$releaseAdapter = @'
import importlib
from statistics import mean, median

MANIFESTS = {
    "apps/larp/Cargo.toml": "larp", "Cargo.lock": "larp",
    "launcher/src-tauri/Cargo.toml": "larp-launcher",
    "launcher/src-tauri/Cargo.lock": "larp-launcher",
    "launcher/package.json": None, "launcher/src-tauri/tauri.conf.json": None
}
BAD = re.compile(r"(?i)gta[\s\u002d\u2010-\u2015_]*(?:6|vi)|grand[\s\u002d\u2010-\u2015_]*theft|\u2014")

def hygiene(text, name):
    require(not BAD.search(text), "public copy: " + name)

def versions(repo, version):
    require(re.fullmatch(r"\d+\.\d+\.\d+(?:-(?:beta|rc)\.\d+)?", version), "bad version")
    for file, name in MANIFESTS.items():
        path = repo / file
        if name:
            packages = tomllib.loads(path.read_text("utf-8-sig"))["package"]
            if not isinstance(packages, list):
                packages = [packages]
            found = [p["version"] for p in packages if p["name"] == name]
        else:
            found = [proof.read(path)["version"]]
        require(found == [version], "version: " + file)
    text = (repo / "CHANGELOG.md").read_text("utf-8-sig")
    current = re.split(r"(?m)^##[ \t]+", text, maxsplit=2)[1]
    require(current.split()[0] in (version, version.split("-")[0]), "CHANGELOG.md first heading")
    hygiene(current, "CHANGELOG.md")

def clean_build_log(log, pkg):
    # Cargo may warn or ignore unrelated tests. Require the packager's actual
    # completion line and reject dirty/partial invocations and failure markers.
    identity = re.escape(f"v{pkg['version']}, build {pkg['buildId']}")
    require(re.search(r"(?m)^Wrote .+ and SHA256SUMS\.txt: " + identity +
                      r" \([1-9]\d* shader files\)\.\r?$", log) and not re.search(
        r"(?im)\b(?:allowdirty|dryrun|skipbuild|uncommitted changes|dirty (?:build|checkout|working tree)|"
        r"(?:build|checkout|working tree) (?:is )?dirty|build failed|test result: FAILED)\b|"
        r"^\s*(?:fatal )?error(?:\[[^\]]+\])?:|\bexit(?:ed)?(?: with)?(?: ?code)?[ :=]+-?[1-9]\d*\b",
        log), "build log")

def runtime_inputs(argv, log, pkg):
    require(type(argv) is list and argv and all(type(a) is str for a in argv)
            and argv[0] == "scripts/build-release.ps1", "build command")
    expected = {"buildId": pkg["buildId"]}
    seen = set()
    args = iter(argv[1:])
    for flag in args:
        require(flag in ("-WithLinux", "-Toolchain", "-PgoProfdata") and flag not in seen,
                "unexpected or duplicate build flag")
        seen.add(flag)
        if flag == "-WithLinux":
            continue
        value = next(args, "")
        require(value.strip() and not value.lstrip().startswith("-") and not re.search(r"[\x00-\x1f]", value),
                "missing or invalid build argument")
        if flag == "-Toolchain":
            require(re.fullmatch(r"[A-Za-z0-9._-]+", value), "invalid toolchain")
            expected["toolchain"] = value
        else:
            expected["pgoProfdata"] = value
    records = [line.removeprefix("Runtime build inputs: ") for line in log.splitlines()
               if line.startswith("Runtime build inputs:")]
    if len(expected) == 1:
        require(not records, "undeclared runtime inputs")
        return
    require(len(records) == 1, "missing or duplicate runtime inputs")
    actual = proof.loads(records[0])
    require(type(actual) is dict, "invalid runtime inputs")
    if "pgoProfdata" in expected:
        digest = actual.get("pgoProfdataSha256")
        require(type(digest) is str and re.fullmatch(r"[0-9a-f]{64}", digest), "profile SHA-256")
        expected["pgoProfdataSha256"] = digest
    require(actual == expected, "runtime inputs disagree with build command")

def provenance(build, pkg):
    b = proof.read(build)
    base, head = b["base"], pkg["revision"]
    proof.schema(base, "revision")
    require(base != head and git("rev-parse", "HEAD") == head and
            git("tag", "--points-at", base, "--list", "v" + b["baseline"]["version"]), "shipped base or HEAD")
    git("merge-base", "--is-ancestor", base, head)
    git("diff", "--check", base, head, "--")
    diff = git("diff", "--no-color", "--no-ext-diff", "-U0", base, "--")
    hygiene("\n".join(line[1:] for line in diff.splitlines() if line.startswith("+")
                      and not line.startswith("+++ b/")), "added lines")
    for name in git("ls-files", "--others", "--exclude-standard", "-z").split("\0"):
        if name:
            data = proof.local(REPO, name).read_bytes()
            if b"\0" not in data:
                hygiene(data.decode("utf-8-sig"), name)
    require(not git("status", "--porcelain", "--untracked-files=all"), "dirty checkout")
    proof.verify_package(b["baseline"])
    require(b["baseline"]["revision"] == base and b["tag"] == "v" + pkg["version"]
            and b["package"] == pkg
            and type(b["exitCode"]) is int and b["exitCode"] == 0, "clean build provenance")
    log = proof.verify(build.parent, b["log"]).read_text("utf-8-sig")
    clean_build_log(log, pkg)
    runtime_inputs(b["argv"], log, pkg)
    hygiene(proof.verify(build.parent, b["notes"]).read_text("utf-8-sig"), "notes")
    manifest = proof.verify(build.parent, b["manifest"])
    require(manifest.name == "manifest.txt" and manifest.stat().st_size and
            not manifest.is_relative_to(REPO), "missing private translation inventory")
    return b["baseline"], manifest

def translation(dist, manifest):
    # Compare the checked private shader-manifest output with the embedded table.
    # The shader-key subcommand verifies table checksums and the source digest.
    exe = dist / "vodka-win64/vodka.exe"
    with tempfile.TemporaryDirectory() as temp:
        out = native([exe, "shader-key", "--diff", manifest.parent, "--require-equal"], cwd=temp)
    require(re.search(r"key manifest [0-9a-f]{16} profiles \S+ programs [1-9]\d*", out),
            "no verified embedded translation profiles")

def preparation(path, pkg):
    doc = cli("validate", path, "--kind", "run")
    p = doc["payload"]
    require(p["mode"] == "prepare" and p["package"] == pkg, "wrong Full preparation")
    logs = [ref for ref in doc["artifacts"] if ref["role"] in ("stdout", "stderr", "victory")]
    output = {ref["role"]: proof.verify(path.parent, ref).read_text("utf-8-sig") for ref in logs}
    prep_summary(output["stdout"] + "\n" + output["stderr"])
    require(telemetry.records(path.parent, logs)[0]["profileHit"] is True, "Full profile hit absent")
    return p

def installer(dist, pkg):
    # Inspect NSIS without executing the installer. Only extract known payload paths.
    setup = dist / SETUP
    listing = native(["7z", "l", "-slt", "-ba", "-sccUTF-8", setup])
    names = [s.replace("\\", "/") for s in re.findall(r"(?m)^Path = ([^\r\n]+)", listing)]
    files = {f["path"] for f in pkg["files"]}
    require(len(names) == len(set(names)) and files <= set(names) and
            set(names) - files <= {"Uninstall.exe", "$PLUGINSDIR/modern-wizard.bmp",
                                   "$PLUGINSDIR/nsDialogs.dll", "$PLUGINSDIR/System.dll"},
            "installer inventory")
    with tempfile.TemporaryDirectory() as temp:
        native(["7z", "x", "-y", "-sccUTF-8", "-o" + temp, setup, *sorted(files)])
        proof.verify_package(pkg, Path(temp))

PINS = "disk_formats translation_inputs pipeline_keys replacement_inputs shipped_replacements".split()
VENDOR = ["vendor::tests::" + n for n in ("policy_lint_rejects_direct_vendor_checks",
          "only_vendor_module_selects_host_policy", "tool_and_runtime_publish_same_settings")]
CACHE = ["shader_cache::tests::" + n for n in (
    "source_basis_when_sources_differ", "source_basis_when_no_profile_matches",
    "source_basis_for_unlisted_and_error_programs", "source_basis_with_any_postfx_strip",
    "source_basis_for_unpromoted_variants", "output_and_source_key_spaces_are_disjoint",
    "output_key_moves_iff_digest_moves")] + ["pipeline::blobs::tests::queued_loads_are_not_disk_loads"]
KEY = ["manifest_in_tree_parses", "manifest_damage_holds_for_nothing"]

def cargo_suite(label, args, required, env, exact=False):
    command = ["cargo", "test", "--locked", *args, "--", "--format", "pretty"]
    if exact:
        command += ["--exact", *required]
    listing = native(command + ["--list"], env=env, timeout=1800)
    names = re.findall(r"(?m)^(\S+): test\r?$", listing)
    require(len(set(names)) == len(names) and set(required) <= set(names)
            and (label == "key" or len(names) == len(required)), label + " discovery")
    output = native(command, env=env, timeout=1800)
    passed = re.findall(r"(?m)^test (\S+) \.\.\. ok\r?$", output)
    require(sorted(passed) == sorted(names) and
            f"test result: ok. {len(names)} passed; 0 failed; 0 ignored;" in output, label + " results")
    return dict(name=label, discovered=len(names), executed=len(passed), failed=0)

def tests(dist, results):
    env = dict(os.environ)
    env.pop("VODKA_SHADER_REPLACE_DIR", None)
    for name, marker in [("check.ps1", r"test result: ok\. [1-9]\d* passed;"),
                         ("tests/build-release.ps1", r"Release packaging checks passed\."),
                         ("tests/get-runtimes.ps1", r"get-runtimes tests passed\.")]:
        out = native(["powershell.exe", "-NoProfile", "-File", SCRIPTS / name], env=env, timeout=7200)
        require(re.search(marker, out), name + " incomplete")
        results.append(dict(name=name, discovered=1, executed=1, failed=0))
    for name, target, wanted, exact in [
        ("v072_cache_compat", ["-p", "larp-gpu", "--test", "v072_cache_compat"], PINS, False),
        ("vendor", ["-p", "larp-gpu", "--lib"], VENDOR, True),
        ("key", ["-p", "larp-shader", "--test", "key"], KEY, False),
        ("shader_cache", ["-p", "larp-gpu", "--lib"], CACHE, True)]:
        suite_env = env
        if name == "v072_cache_compat":
            suite_env = dict(env, VODKA_SHADER_REPLACE_DIR=str(dist / "vodka-win64/shader-replace"))
        results.append(cargo_suite(name, target, wanted, suite_env, exact))

def prologue(path, pkg, checks):
    def metrics(file, rain):
        doc = cli("validate", file, "--kind", "run")
        p = doc["payload"]
        require(p["mode"] == "prologue" and p["package"] == pkg and p["settings"]["weather"] == rain,
                "prologue identity")
        samples = prologue_samples(telemetry.parse(file.parent, doc))
        require(samples and samples[-1]["qpcNs"] - samples[0]["qpcNs"] >= 120_000_000_000 and
                (proof.timestamp(samples[0]["utc"]) - proof.timestamp(p["processStartUtc"])).total_seconds()
                >= 15 and all(0 < telemetry.counter(x, "gpuPercent") <= 100 for x in samples), "prologue window")
        fps = median(b["frames"] * 1e9 / (b["qpcNs"] - a["qpcNs"]) for a, b in zip(samples, samples[1:]))
        return doc, fps, mean(x["gpuPercent"] for x in samples)
    on, fps, gpu = metrics(path, "on")
    ref, = [x for x in on["artifacts"] if x["role"] == "rainControl"]
    off, base, usage = metrics(proof.verify(path.parent, ref), "off")
    a, b = off["payload"], on["payload"]
    require(a["runId"] != b["runId"] and a["cacheInstanceId"] != b["cacheInstanceId"] and
            a["cacheSeedSha256"] == b["cacheSeedSha256"] and
            dict(a["settings"], weather="on") == b["settings"], "prologue mismatch")
    for key, value, minimum in (("fps", fps, base * .97), ("gpu", gpu, usage * .95)):
        checks.append(proof.check(key, "prologue", "fail" if value < minimum else "pass", value, minimum))

def comparisons(root, p, baseline, checks):
    # The CLI's releaseInput consumer intentionally accepts only approved chains.
    # Replay pending/failed comparisons too, so these keep their original status.
    cmp = importlib.import_module("compare-virage-runs")
    linked, routes = set(), []
    for ref in p["comparisons"]:
        path = proof.verify(root, ref)
        doc = proof.validate(proof.read(path), path.parent, "comparison")
        files = {r["role"]: proof.verify(path.parent, r) for r in doc["artifacts"]}
        for key, pkg in (("baseline", baseline), ("candidate", p["package"])):
            require(proof.read(files[key])["payload"]["package"] == pkg, "stale " + key)
        replay = cmp.compare(files["baseline"].parent, files["candidate"].parent, files.get("review"), path.parent)
        require(all(doc[k] == replay[k] for k in ("payload", "checks", "artifacts", "diagnostics")),
                "comparison replay")
        checks.extend(replay["checks"])
        routes.extend(x["route"] for x in replay["payload"]["legs"])
        if "review" in files:
            linked.add(proof.sha(files["review"]))
    require(linked == {proof.sha(proof.verify(root, r)) for r in p["reviews"]} and
            sorted(routes) == sorted(["jason-house", "vice-city-downtown-1", "fast-drive", "rain-day-night"]),
            "review or route coverage")

def release(dist, evidence, output, profile=None):
    dist, evidence = full_path(dist), full_path(evidence)
    output = report_path(output, [dist, evidence], "release")
    root = evidence.parent
    checks, refs = [], []
    payload = dict(mode="release", package=None, inputSha256=None, tests=[])
    step = "INPUT"
    try:
        ref = proof.reference(output.parent, evidence.relative_to(output.parent).as_posix(), "releaseInput")
        refs.append(ref)
        payload["inputSha256"] = ref["sha256"]
        doc = proof.validate(proof.read(evidence), root, "releaseInput")
        p = doc["payload"]
        pkg = p["package"]
        payload["package"] = pkg
        def source(key):
            return proof.verify(root, p[key])
        step = "VERSION"
        versions(REPO, pkg["version"])
        step = "BUILD"
        baseline, manifest = provenance(source("build"), pkg)
        step = "REBUILD"
        def verify_dist():
            for key, name in (("zip", ZIP), ("setup", SETUP), ("checksums", "SHA256SUMS.txt")):
                require(proof.sha(source(key)) == proof.sha(proof.local(dist, name)), "stale " + key)
            require(inspect_package(dist / ZIP, pkg["revision"], pkg["version"], True) == pkg, "stale package")
            for name in ("README.md", "CHANGELOG.md", "LICENSE"):
                require(proof.sha(dist / "vodka-win64" / name) == proof.sha(REPO / name), "stale copy " + name)
        verify_dist()
        installer(dist, pkg)
        checks.append(proof.check(step, "release"))
        step = "TRANSLATION"
        translation(dist, manifest)
        step = "PREPARE"
        prep = preparation(source("prepare"), pkg)
        step = "RESTART"
        modes, sessions = set(), {prep["runId"]}
        for pair in p["restarts"]:
            prime, restart = (proof.verify(root, pair[key]) for key in ("prime", "restart"))
            identities = cli("restart", prime, restart)
            ids = {identities["prime"], identities["restart"]}
            require(not ids.intersection(sessions), "reused restart pair")
            sessions.update(ids)
            first = proof.read(prime)["payload"]
            require(first["package"] == pkg and proof.timestamp(prep["endedUtc"]) <
                    proof.timestamp(first["startedUtc"]) and prep["cacheInstanceId"] == first["cacheInstanceId"]
                    and dict(first["settings"], lazy=prep["settings"]["lazy"]) == prep["settings"],
                    "prime and preparation mismatch")
            modes.add(first["settings"]["lazy"])
        require(False in modes, "missing shipping default eager restart")
        checks.append(proof.check(step, "release", observed=sorted(modes)))
        step = "PROLOGUE"
        prologue(source("prologue"), pkg, checks)
        step = "VISUAL"
        comparisons(root, p, baseline, checks)
        step = "PROFILE"
        require(profile and proof.read(full_path(profile)) == p["profileLock"], "missing or stale requested profile")
        proof.check_release_profiles(root, p)
        step = "TESTS"
        tests(dist, payload["tests"])
        step = "REBUILD"
        verify_dist()
        proof.verify(output.parent, ref)
        provenance(source("build"), pkg)
        step = "CHAIN"
        if proof.reduce_checks(checks)["exitCode"] == 0:
            cli("validate", evidence, "--kind", "releaseInput")
        verify_dist()
    except Exception as exc:
        checks.append(proof.check(step, "release", "unverified", str(exc)))
    return publish("release", SCRIPTS / "release-check.ps1", output, payload, checks, refs)
'@

if ($MyInvocation.InvocationName -ne '.') {
    Invoke-Proof $releaseAdapter 'sys.exit(terminal(release))' @($Dist,$Evidence,$JsonOut,$Profile)
}
