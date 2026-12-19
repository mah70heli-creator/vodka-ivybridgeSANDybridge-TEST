#requires -Version 5.1
<#
.SYNOPSIS
Stage one local playtest or restore the byte-exact settings from a private receipt.
.DESCRIPTION
Use a portable build from this checkout's HEAD with its SHA256SUMS.txt.
The report's references are relative to the receipt directory (proof.py --root).
No save or cache is replaced. Keep the old installation and the transaction files.
.EXAMPLE
.\scripts\stage-playtest.ps1 -Package dist\vodka-win64.zip -Profile profile.json -JsonOut playtest.json
.EXAMPLE
.\scripts\stage-playtest.ps1 --restore F:\private\receipt.json -JsonOut playtest.json
#>
param([string]$Package, [Alias('-restore')][string]$Restore, [string]$JsonOut, [string]$Profile)
$ErrorActionPreference = 'Stop'
Import-Module "$PSScriptRoot\lib\Proof.psm1" -Force

$stageAdapter = @'
import ctypes, msvcrt, time, _winapi
from ctypes import wintypes as win

BASE = Path("F:/UserData/larp-launcher")
GAME = "game_scarlett_master.exe"
CONFIG = "launcher-config.json"
BACKUP = "backup.json"
JOURNAL = "receipt.json"
KEEP = ("dlss", "fsr", "streamline", "D3D12", "xess", "mfg", "mods", "plugins",
        "bindings.ini", "RTX40MFG-UI.ini")
PS = ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop';"]

def idle(phase):
    try:
        native([*PS, "if (Get-Process -Name 'vodka*','larp*','dxc*','ShaderCompileWorker*') { exit 2 }"], timeout=15)
    except Exception as exc:
        raise RuntimeError("active process or uncertain inventory at " + phase) from exc

@contextmanager
def lock(base):
    with full_path(base / "playtest.lock").open("a+b") as stream:
        stream.seek(0)
        msvcrt.locking(stream.fileno(), msvcrt.LK_NBLCK, 1)
        yield

def durable(file, data):
    with file.open("xb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    require(file.read_bytes() == data, "write verification " + file.name)

def require_unchanged(unchanged, backup):
    if not unchanged:
        reason = f"concurrent launcher edit; backup at {backup}"
        print(reason, file=sys.stderr, flush=True)
        raise ValueError(reason)

def swap(config, data, expected, phase, backup):
    idle(phase + "-write")
    temp = config.with_name(str(uuid.uuid4()) + ".part")
    durable(temp, data)
    try:
        idle(phase + "-swap")
        require_unchanged(proof.sha(full_path(config)) == expected, backup)
        os.replace(temp, config)
        require(config.read_bytes() == data, "config readback")
    finally:
        temp.unlink(missing_ok=True)

def inventory(exe, override=""):
    root = full_path(exe).parent
    files = [proof.reference(root, name, "executable") for name in sorted(TOOLS)]
    require(not override or Path(override).is_absolute(), "relative shader override")
    side = full_path(override or root / "shader-replace")
    for file in proof.tree(side):
        files.append(proof.reference(side, file.relative_to(side).as_posix(), "sidecar"))
    require(len(files) > 2, "missing prior sidecars")
    return sorted(files, key=lambda x: x["path"])

def verify_stage(root, pkg):
    proof.verify_package(pkg)
    for ref in pkg["files"]:
        proof.verify(root, ref)
    require({file.relative_to(root).as_posix() for file in proof.tree(root / "shader-replace")} ==
            {f["path"] for f in pkg["files"] if f["role"] == "sidecar"}, "extra replacement")

def staged_dir(old, pkg, tx):
    return old.parent.parent / ("vodka-" + pkg["buildId"] + "-" + tx)

def config_bytes(original, root):
    saved = proof.loads(original.decode("utf-8-sig"))
    saved["paths"].update(larpExe=str(root / "vodka.exe"), shaderReplace=str(root / "shader-replace"))
    bom = b"\xef\xbb\xbf"
    return (bom if original.startswith(bom) else b"") + proof.canonical(saved) + b"\n"

def receipt_paths(base, receipt):
    path = full_path(receipt)
    tx = path.parent.name
    proof.schema(tx, "uuid")
    require(path == base / "playtests" / tx / JOURNAL, "receipt outside private root")
    return path, tx

def restore(base, receipt, result):
    path, tx = receipt_paths(base, receipt)
    result["transactionId"] = tx
    journal = proof.read(path)
    backup = proof.local(path.parent, BACKUP)
    require(journal["transactionId"] == tx and proof.sha(backup) == journal["before"], "backup hash")
    original = backup.read_bytes()
    saved = proof.read(backup)["paths"]
    old = full_path(saved["larpExe"])
    stage = staged_dir(old, journal["package"], tx)
    require(old.name.lower() == "vodka.exe" and old.drive.upper() == base.drive.upper() and
            str(old) == journal["old"] and str(stage / "vodka.exe") == journal["new"]
            and inventory(old, saved.get("shaderReplace")) == journal["oldFiles"], "old installation changed")
    config = full_path(base / CONFIG)
    result["backup"] = proof.reference(path.parent, BACKUP, "backup")
    current = proof.sha(config)
    if current != journal["before"]:
        require_unchanged(current == journal["after"] and config.read_bytes() == config_bytes(original, stage),
                          backup)
        verify_stage(full_path(stage), journal["package"])
        swap(config, original, current, "restore", backup)
    idle("restored")
    require(proof.sha(config) == journal["before"] and proof.read(config)["paths"] == saved,
            "restored identity")
    result.update(configSha256=journal["before"], rollback="restored")
    proof.atomic(path, dict(journal, phase="restored"))

def check_plan(plan, stage, paths):
    require(plan["adapter"] and not os.getenv("LARP_WARP"), "unverified device")
    game = Path(paths["gameDir"])
    require(game.is_absolute() and (game / GAME).is_file(), "game path")
    for kind, args in (("prepare", ["prepare-shaders", str(game), "--pipelines"]),
                       ("localWarm", ["run", str(game / GAME), "--execute"])):
        cmd = plan[kind]
        require(Path(cmd["program"]) == stage / "vodka.exe" and Path(cmd["cwd"]) == stage
                and cmd["args"] == args, "launcher command mismatch")
        env = cmd["env"]
        require(all(k.startswith("LARP_") or k == "NO_COLOR" for k in env), "foreign plan variable")
        # The launcher clears inherited overrides. Opt in only for these two recorded children.
        env["LARP_EVIDENCE_TELEMETRY"] = "1"
        for key, path in {"GAME_DIR": game, "SHADER_REPLACE": stage / "shader-replace",
                          "CACHE_DIR": paths["cacheDir"], "DATA_DIR": paths["dataDir"]}.items():
            require(Path(path).is_absolute() and Path(env["LARP_" + key]) == Path(path), key)
    plan["prepare"]["args"][-1:] = ["--prepare-mode", "full"]

def stable(rows):
    samples = []
    for row in rows:
        if row["event"] in ("startup", "render phases"):
            samples.clear()
        if row["event"] == "sample":
            if any(telemetry.counter(row, k) for k in telemetry.ZERO) or not telemetry.counter(row, "frames"):
                samples.clear()
                continue
            if samples and (not 0 < row["qpcNs"] - samples[-1]["qpcNs"] < 2_000_000_000 or
                            row["present"] <= samples[-1]["present"]):
                samples.clear()
            samples.append(row)
    if (samples and any(x["event"] == "startup" for x in rows)
            and samples[-1]["qpcNs"] - samples[0]["qpcNs"] >= 5_000_000_000):
        return [{k: row[k] for k in ("present", "making", "pending_writes")} for row in samples]
    return []

def live_ready(folder, prologue=False):
    # Ignore an incomplete last write. Final validation replays all logs after close.
    rows = {}
    for name in ("stdout.log", "stderr.log"):
        previous = -1
        for line in (folder / name).read_bytes().split(b"\n")[:-1]:
            if telemetry.MARKER.encode() in line:
                row = proof.loads(telemetry.ANSI.sub("", line.decode()).split(telemetry.MARKER, 1)[1])
                qpc = telemetry.counter(row, "qpcNs")
                require(qpc > previous and (qpc not in rows or proof.canonical(rows[qpc]) == proof.canonical(row)),
                        "duplicate, unordered or contradictory telemetry")
                rows[qpc] = row
                previous = qpc
    ordered = [rows[q] for q in sorted(rows)]
    if not ordered or ordered[0]["event"] != "effective":
        return False, []
    if prologue:
        samples = prologue_samples(ordered)
        if not samples or samples[-1]["qpcNs"] - samples[0]["qpcNs"] < 120_000_000_000:
            return True, []
    return True, stable(ordered)

def request_close(pid, birth):
    native([*PS, f"$p=Get-Process -Id {pid}; if ($p.StartTime.ToFileTimeUtc() -ne {birth}"
            " -or -not $p.CloseMainWindow()) { exit 2 }"], timeout=15)

class PendingSession(RuntimeError):
    pass

def wait_warm(proc, pid, birth, folder, *, prologue=False, startup_timeout=45, warm_timeout=600, close_timeout=45):
    exited = False
    try:
        started = time.monotonic()
        while _winapi.WaitForSingleObject(proc, 400) == _winapi.WAIT_TIMEOUT:
            effective, drain = live_ready(folder, prologue)
            elapsed = time.monotonic() - started
            if not effective and elapsed >= startup_timeout:
                raise TimeoutError("missing effective telemetry")
            if elapsed >= warm_timeout:
                raise TimeoutError("localWarm")
            if drain:
                return
        exited = True
        raise RuntimeError("warm process exited before readiness")
    finally:
        if not exited:
            try:
                request_close(pid, birth)
            finally:
                # Even a failed close request may race a normal shutdown. Wait on
                # the original handle before querying descendants or restoring.
                if _winapi.WaitForSingleObject(proc, int(close_timeout * 1000)) == _winapi.WAIT_TIMEOUT:
                    raise PendingSession("owned warm process did not exit after close")

def wait_idle_job(kernel, job):
    # JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.ActiveProcesses at byte offset 40.
    accounting = (win.DWORD * 12)()
    deadline = time.monotonic() + 5
    while True:
        if not kernel.QueryInformationJobObject(job, 1, accounting, ctypes.sizeof(accounting), None):
            raise PendingSession("unknown job state: " + str(ctypes.get_last_error()))
        if not accounting[10]:
            return
        if time.monotonic() >= deadline:
            raise PendingSession("active descendants")
        time.sleep(.1)

# A suspended child joins a private job before any of its code can run.
# Closing our handle does not kill anyone. Outstanding work prevents rollback.
def run_process(folder, cmd, kind):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = win.HANDLE
    job = win.HANDLE(kernel.CreateJobObjectW(None, None))
    require(job.value, "cannot create process job")
    proc = thread = None
    try:
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("LARP_", "DARNER_"))}
        for key, val in cmd["env"].items():
            if val is None:
                env.pop(key, None)
            else:
                env[key] = val
        with open(os.devnull, "rb") as stdin, (folder / "stdout.log").open("xb") as out, \
                (folder / "stderr.log").open("xb") as err:
            handles = [msvcrt.get_osfhandle(s.fileno()) for s in (stdin, out, err)]
            for handle in handles:
                os.set_handle_inheritable(handle, True)
            startup = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESTDHANDLES,
                hStdInput=handles[0], hStdOutput=handles[1], hStdError=handles[2],
                lpAttributeList={"handle_list": handles})
            idle(kind + "-spawn")
            began = proof.now()
            proc, thread, pid, _ = _winapi.CreateProcess(cmd["program"],
                subprocess.list2cmdline([cmd["program"], *cmd["args"]]), None, None, True,
                subprocess.CREATE_NO_WINDOW | 4, env, cmd["cwd"], startup)
            times = [ctypes.c_ulonglong() for _ in range(4)]
            try:
                require(kernel.AssignProcessToJobObject(job, win.HANDLE(proc)) and
                        kernel.GetProcessTimes(win.HANDLE(proc), *(ctypes.byref(t) for t in times)),
                        "job assignment or creation time unavailable")
                require(kernel.ResumeThread(win.HANDLE(thread)) == 1, "cannot start owned process")
            except Exception:
                _winapi.TerminateProcess(proc, 2)  # Only our never-started, suspended child.
                raise
            birth = times[0].value
            if kind != "prepare":
                wait_warm(proc, pid, birth, folder, prologue=kind == "prologue")
            else:
                deadline = time.monotonic() + 3600
                while _winapi.WaitForSingleObject(proc, 400) == _winapi.WAIT_TIMEOUT:
                    if time.monotonic() >= deadline:
                        raise TimeoutError(kind)
            require(_winapi.GetExitCodeProcess(proc) == 0, "unclean exit")
            return pid, birth, began, proof.now()
    finally:
        try:
            wait_idle_job(kernel, job)
        finally:
            for handle in (thread, proc, job.value):
                if handle:
                    _winapi.CloseHandle(handle)

def matches_birth(start, birth):
    # Python timestamps truncate FILETIME's final 100 ns digit.
    epoch = datetime.datetime(1601, 1, 1, tzinfo=datetime.timezone.utc)
    ft = ((proof.timestamp(start) - epoch) // datetime.timedelta(microseconds=1)) * 10
    return 0 <= birth - ft < 10

def collect(folder, plan, kind, pkg, tx, verify):
    cmd = plan[kind]
    cache = Path(cmd["env"]["LARP_CACHE_DIR"])
    seed = proof.digest(sorted((f.relative_to(cache).as_posix(), proof.sha(f))
                               for f in proof.tree(cache)) if cache.exists() else [])
    verify()
    idle(kind + "-launch")
    pid, birth, began, ended = run_process(folder, cmd, kind)
    idle(kind + "-exit")
    merged = b"\n".join((folder / (name + ".log")).read_bytes() for name in ("stdout", "stderr"))
    durable(folder / "victory.log", merged)
    refs = [proof.reference(folder, name + ".log", name) for name in ("stdout", "stderr", "victory")]
    rows = telemetry.records(folder, refs[:2])
    start = rows[0]["processStartUtc"]
    require(matches_birth(start, birth) and pid == rows[0]["pid"], "foreign session")
    settings = rows[0]["settings"]
    require(settings["adapter"] == plan["adapter"], "adapter mismatch")
    samples = [r for r in rows if r["event"] == "sample"]
    window = samples if samples else rows
    tool = SCRIPTS / ("collect-release-evidence.ps1" if plan.get("release") else "stage-playtest.ps1")
    data = dict(runId=folder.name + tx, role="local", mode=kind, package=pkg, pid=pid, exitCode=0,
                startedUtc=began, endedUtc=ended, processStartUtc=start, cacheInstanceId=tx,
                cacheSeedSha256=seed, settings=settings,
                settingsSha256=proof.digest(settings), passes=[], track=dict(name=kind, sha256=proof.digest(cmd)),
                toolset=dict(recorderSha256=proof.sha(tool), policySha256=proof.sha(CLI),
                             runtimeSha256=proof.sha(cmd["program"])),
                telemetry=dict(logSha256=refs[-1]["sha256"], samples=len(samples),
                               startQpcNs=window[0]["qpcNs"], endQpcNs=window[-1]["qpcNs"] - 1))
    proof.atomic(folder / "evidence.json", proof.envelope("run", data, refs, tool))

def stage(base, archive, result, path, diagnostics, profile):
    expected = proof.profile_settings(profile, local=True)
    result["profileLock"] = profile
    tx = result["transactionId"]
    config = full_path(base / CONFIG)
    original = config.read_bytes()
    before = proof.sha(config)
    paths = proof.read(config)["paths"]
    old = full_path(paths["larpExe"])
    require(old.drive.upper() == base.drive.upper() and old.name.lower() == "vodka.exe" and
            Path(paths["larpExe"]).is_absolute(), "expected absolute F: runner")
    old_files = inventory(old, paths.get("shaderReplace"))
    revision = git("rev-parse", "HEAD")
    version = tomllib.loads((REPO / "apps/larp/Cargo.toml").read_text("utf-8"))["package"]["version"]
    pkg = inspect_package(archive, revision, version)
    replacements = {Path(item["path"]).relative_to("shader-replace")
                    for item in pkg["files"] if item["role"] == "sidecar"}
    for item in old_files:
        if item["role"] == "sidecar":
            require(Path(item["path"]) in replacements,
                    "extra replacement in previous installation: " + item["path"])
    if (archive.parent / "vodka-win64").exists():
        proof.verify_package(pkg, archive.parent / "vodka-win64")
    result["package"] = pkg
    root = staged_dir(old, pkg, tx)
    require(not root.exists() and not root.is_relative_to(REPO), "unsafe stage destination")
    staged = config_bytes(original, root)
    copies = []
    for name in KEEP:
        src = old.parent / name
        if src.exists():
            copies.extend(proof.tree(src) if src.is_dir() else [proof.plain(src)])
    size = sum(x.stat().st_size for x in copies) + sum(x["bytes"] for x in pkg["files"])
    require(shutil.disk_usage(base).free > size + len(original) * 3 + 1024**3, "insufficient free space")
    idle("create")
    full_path(path.parent).mkdir(parents=True)
    idle("backup")
    backup = path.parent / BACKUP
    durable(backup, original)
    require(proof.sha(backup) == before, "backup verification")
    result["backup"] = proof.reference(path.parent, BACKUP, "backup")
    idle("extract")
    root.mkdir()
    with zipfile.ZipFile(archive) as z:
        for item in pkg["files"]:
            name = item["path"]
            dest = root / proof.safe_name(name)
            dest.parent.mkdir(exist_ok=True, parents=True)
            with z.open(name) as source, dest.open("xb") as target:
                shutil.copyfileobj(source, target)
    idle("runtimes")
    for src in copies:
        dst = root / src.relative_to(old.parent)
        dst.parent.mkdir(exist_ok=True, parents=True)
        shutil.copy2(src, dst)
        require(proof.sha(src) == proof.sha(dst), "changed runtime")
    verify_stage(root, pkg)
    idle("journal")
    preview = path.parent / CONFIG
    durable(preview, staged)
    journal = dict(transactionId=tx, package=pkg, before=before, after=proof.sha(preview),
                   old=str(old), new=str(root / "vodka.exe"), oldFiles=old_files, phase="prepared")
    proof.atomic(path, journal)
    diagnostics.append(dict(receipt=str(path), stage=str(root)))
    print("Receipt", path, flush=True)
    idle("plan")
    plan = proof.loads(native([root / "vodka-launcher.exe", "--playtest-plan", path.parent], cwd=root, timeout=30))
    check_plan(plan, root, paths)
    inventory_path = path.parent / "package.json"
    proof.atomic(inventory_path, pkg)
    for kind in ("prepare", "localWarm"):
        plan[kind]["env"]["LARP_EVIDENCE_INVENTORY"] = str(inventory_path)
    idle("plan-exit")
    require(proof.sha(backup) == before and preview.read_bytes() == staged, "changed backup or plan")
    verify_stage(root, pkg)
    swap(config, staged, before, "install", backup)
    result["configSha256"] = journal["after"]
    def verify():
        verify_stage(root, pkg)
        require(proof.read(proof.plain(inventory_path)) == pkg, "changed package inventory")
        require_unchanged(config.read_bytes() == staged, backup)
        require(proof.sha(backup) == before and inventory(old, paths.get("shaderReplace")) == old_files,
                "transaction changed")
    for kind in ("prepare", "localWarm"):
        verify()
        idle(kind)
        proof.atomic(path, dict(journal, phase=kind))
        folder = path.parent / kind
        folder.mkdir()
        collect(folder, plan, kind, pkg, tx, verify)
        idle(kind + "-finished")
        file = folder / "evidence.json"
        doc = cli("validate", file, "--kind", "run")
        p = doc["payload"]
        require(p["mode"] == kind and p["package"] == pkg and p["settings"]["adapter"] == plan["adapter"],
                "local recording mismatch")
        require(p["settings"] == expected, "playtest settings drift")
        text = (folder / "victory.log").read_text("utf-8-sig")
        if kind == "prepare":
            prep_summary(text)
        else:
            rows = telemetry.records(folder, [r for r in doc["artifacts"] if r["role"] == "victory"])
            result["drain"] = stable(rows)
            require(result["drain"], "unstable startup drain")
        result[kind] = proof.reference(path.parent, kind + "/evidence.json", kind)
    verify()
    idle("handoff")
    proof.atomic(path, dict(journal, phase="ready"))

def playtest(operation, source, output, profile=None):
    tx = str(uuid.uuid4())
    restoring = operation == "restore"
    result = dict(operation="restore" if restoring else "stage", transactionId=tx,
                  configSha256=None, backup=None, rollback="failed" if restoring else "none")
    if not restoring:
        result.update(package=None, profileLock=None, prepare=None, localWarm=None, drain=[], contention=False)
    diagnostics, checks = [], []
    output = report_path(output, [BASE, Path(os.path.abspath(source))], "playtest")
    phase = "arguments"
    try:
        require(operation in ("stage", "restore"), "choose either -Package or -Restore")
        source = full_path(source)
        if restoring:
            path, tx = receipt_paths(BASE, source)
            diagnostics.append(dict(receipt=str(path)))
            result["transactionId"] = tx
        else:
            require(profile, "stage requires -Profile")
            require(source.name == ZIP and source.is_file(), "missing package")
            path = BASE / "playtests" / tx / JOURNAL
        base = full_path(BASE)
        phase = "lock"
        idle(phase)
        with lock(base):
            try:
                phase = operation
                idle(phase)
                if restoring:
                    restore(base, path, result)
                else:
                    stage(base, source, result, path, diagnostics,
                          proof.read(full_path(profile)))
                checks.append(proof.check("LOCAL", phase))
                return publish("playtest", SCRIPTS / "stage-playtest.ps1", output, result, checks, [], diagnostics)
            except Exception as failure:
                if not restoring and path.exists():
                    result["rollback"] = "failed"
                    try:
                        if isinstance(failure, PendingSession):
                            raise failure
                        idle("rollback")
                        restore(base, path, result)
                    except Exception as blocked:
                        diagnostics.append(dict(pendingRecovery=str(path), reason=str(blocked)))
                raise
    except Exception as exc:
        if not restoring:
            result["contention"] = isinstance(exc, (PendingSession, TimeoutError, PermissionError)) or "active" in str(exc)
        checks = [proof.check("LOCAL", phase, "unverified", str(exc))]
    return publish("playtest", SCRIPTS / "stage-playtest.ps1", output, result, checks, [], diagnostics)
'@

if ($MyInvocation.InvocationName -ne '.') {
    $action = if ($Package -and -not $Restore) { 'stage' }
              elseif ($Restore -and -not $Package) { 'restore' }
              else { 'invalid' }
    $source = if ($Restore) { $Restore } elseif ($Package) { $Package } else { 'missing' }
    Invoke-Proof $stageAdapter 'sys.exit(terminal(playtest))' @($action,$source,$JsonOut,$Profile)
}
