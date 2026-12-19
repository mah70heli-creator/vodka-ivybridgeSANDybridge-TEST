#requires -Version 5.1
# Keep QPC ticks, UTF-8 paths, TOML and strict JSON in the same isolated
# interpreter as the evidence library. The pipe contains only static source.
function Invoke-Proof {
    param([string]$Adapter, [string]$Main, [string[]]$Arguments)
    $ErrorActionPreference = 'Stop'
    $python = (Get-Command python.exe -CommandType Application | Select-Object -First 1).Source
    $cli = (Get-Item -LiteralPath "$PSScriptRoot\..\evidence\proof.py").FullName
    $argv = @('-I','-B','-',$cli) + $Arguments
    $OutputEncoding = [Text.UTF8Encoding]::new($false)
    ($bridge + [Environment]::NewLine + $Adapter + [Environment]::NewLine + $Main) | & $python @argv
    if ($LASTEXITCODE -notin 0,1,2,3) { exit 2 }
    exit $LASTEXITCODE
}

$bridge = @'
import sys, os, re, subprocess, tempfile, zipfile, shutil, uuid, datetime, tomllib
from pathlib import Path
from contextlib import contextmanager

CLI = Path(sys.argv[1])
SCRIPTS = CLI.parents[1]
REPO = SCRIPTS.parent
sys.path[:0] = [str(CLI.parent), str(SCRIPTS / "virage")]
import proof, telemetry
from proof import require

def native(args, *, cwd=REPO, timeout=180, env=None):
    result = subprocess.run(args, cwd=cwd, env=env, capture_output=True, timeout=timeout)
    if result.returncode:
        raise ValueError(f"{args[0]} exit {result.returncode}: " +
                         (result.stderr or result.stdout)[-1200:].decode("utf-8", "replace"))
    return result.stdout.decode("utf-8-sig")

def cli(*args, output=None):
    # Never read an existing destination as the result of a failed invocation.
    with tempfile.TemporaryDirectory() as temp:
        path = output or Path(temp) / "result.json"
        argv = [sys.executable, "-I", "-B", CLI, *args, "--json-out", path]
        result = subprocess.run(argv, capture_output=True, timeout=1800)
        require(not result.stderr and (result.returncode == 0 or output is not None),
                result.stderr.decode("utf-8", "replace").strip() or "validator failed")
        doc = proof.read(path)
        require(result.returncode == doc.get("exitCode", 0), "report status mismatch")
        return doc

def publish(kind, tool, output, payload, checks, refs=(), diagnostics=()):
    with tempfile.TemporaryDirectory() as temp:
        request = Path(temp) / "request.json"
        proof.atomic(request, dict(kind=kind, tool=str(tool), payload=payload, checks=checks,
                                   artifacts=list(refs), diagnostics=list(diagnostics)))
        doc = cli("report", request, output=output)
    if not any(os.getenv(k) for k in ("CI", "VODKA_FIXTURE", "VODKA_DRY_RUN", "VODKA_OUTCOMES_DISABLED")):
        proof.outcome(doc, output)
    print(doc["verdict"], *doc["reasons"], flush=True)
    return doc["exitCode"]

def terminal(main):
    try:
        return main(*sys.argv[2:])
    except Exception as e:
        print("INVALID:", e, file=sys.stderr)
        return 2

def git(*args, repo=REPO):
    return native(["git", *args], cwd=repo).strip()

def full_path(path):
    path = Path(os.path.abspath(path))
    for item in [*reversed(path.parents), path]:
        if item.exists() or item.is_symlink():
            proof.plain(item)
    return path

def private_ref(root, path, role):
    return proof.reference(root, path.relative_to(root).as_posix(), role)

def copy_seed(source, dest, *, exclude=None):
    source = full_path(source)
    require(not dest.is_relative_to(source) and not dest.exists(), "overlapping seed")
    def inventory(folder):
        return sorted((p.relative_to(folder).as_posix(), proof.sha(p)) for p in proof.tree(folder))
    files = inventory(source)
    require(files, "empty seed")
    selected = [(name, sha) for name, sha in files if exclude is None or not Path(name).is_relative_to(exclude)]
    dest.mkdir(parents=True)
    for name, _ in selected:
        target = dest / proof.safe_name(name)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(proof.local(source, name), target)
    require(inventory(dest) == selected and inventory(source) == files, "seed drift")
    return proof.digest(selected)

def report_path(name, protected, kind):
    path = full_path(name)
    require(path.suffix.lower() == ".json" and path.parent.is_dir()
            and not any(path.is_relative_to(p) for p in protected), "unsafe report destination")
    if path.exists():
        require(proof.read(path).get("kind") == kind, "output would replace unrelated data")
    return path

TOOLS = {"vodka.exe", "vodka-launcher.exe"}
STATIC = set("""LICENSE README.md CHANGELOG.md linux/README.md linux/run.sh linux/setup.sh
linux/common.sh scripts/get-runtimes.ps1 licenses/Archivo-OFL.txt licenses/D3D12MA-LICENSE.txt
licenses/D3D12MA-NOTICES.txt licenses/NIS-LICENSE.txt licenses/VI-Ultrawide-CREDITS.txt""".split())
SHADER = re.compile(r"shader-replace/[0-9a-f]{16}\.(?:compute|pixel|vertex|mesh)"
                    r"\.(?:dxil|views|interface|cbvs|srvs|tsrvs|tuavs)")
OD = "shader-replace/nvidia-od/191ecaed66eea3b1.compute.dxil"
ZIP = "vodka-win64.zip"
SETUP = "VODKA-Setup.exe"
OPTIONAL = "vodka-linux-x86_64.tar.gz"

def prologue_samples(rows):
    return [row for row in rows if row["event"] == "sample" and
            (proof.timestamp(row["utc"]) - proof.timestamp(row["processStartUtc"])).total_seconds() >= 15]

def prep_summary(text):
    require(re.search(r"\bmode=Full\b", text) and not re.search(
        r"(?i)pipeline checks (?:deferred|unsupported|failed)|shader cache: write failed|"
        r"\b(?:replacement_refused|shader_store_failures|write_failed)=[1-9]|replacements?.*refused=[1-9]", text),
        "Full preparation warning")
    match, = re.findall(r"prepared\s+(\d+)/(\d+) shaders \((\d+) cached, (\d+) newly translated, "
                        r"(\d+) pipelines, (\d+) skipped\)", text)
    done, total, hits, translated, pipelines, skipped = map(int, match)
    require(done > 0 and hits + translated > 0 and done + skipped == total and pipelines, "empty preparation")

def sums(dist, release):
    names = {ZIP}
    for name in (SETUP, OPTIONAL):
        if (dist / name).exists():
            names.add(name)
    require(not release or SETUP in names, "missing setup")
    seen = {}
    for line in proof.local(dist, "SHA256SUMS.txt").read_text("ascii").splitlines():
        match = re.fullmatch(r"([0-9A-Fa-f]{64})  (.+)", line)
        require(match and match[2] in names and match[2] not in seen, "unexpected checksum entry")
        name = match[2]
        seen[name] = proof.sha(proof.local(dist, name))
        require(seen[name] == match[1].lower(), "checksum mismatch " + name)
    require(names == seen.keys(), "missing checksum entry")
    return seen

def build_id(data):
    markers = set(re.findall(rb"VODKA-BUILD-ID:([0-9a-f]{12}-[0-9]{14});", data))
    require(len(markers) == 1, "missing or conflicting build markers")
    marker = markers.pop().decode()
    datetime.datetime.strptime(marker[13:], "%Y%m%d%H%M%S")
    return marker

def inspect_package(path, revision, version, release=False):
    require(path.name == ZIP, "expected " + ZIP)
    sums(path.parent, release)
    with zipfile.ZipFile(path) as z:
        ids = {build_id(z.read(name)) for name in TOOLS}
    require(len(ids) == 1, "mixed build IDs")
    marker = ids.pop()
    require(marker.startswith(revision[:12] + "-"), "candidate commit mismatch")
    pkg = cli("inventory", path, "--revision", revision, "--build-id", marker, "--version", version)
    names = {item["path"] for item in pkg["files"]}
    require({n for n in names if not SHADER.fullmatch(n)} == STATIC | TOOLS | {OD}
            and OD.replace("nvidia-od/", "") in names, "package allowlist")
    if release:
        proof.verify_package(pkg, path.parent / "vodka-win64")
    return pkg
'@
Export-ModuleMember -Function Invoke-Proof
