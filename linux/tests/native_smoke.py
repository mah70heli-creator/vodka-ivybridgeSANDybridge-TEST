"""Exercise the extracted Tauri launcher with a private X server, D-Bus and fake umu."""
import argparse
import ctypes as C
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "linux"))
import package  # noqa: E402


def close_window(window):
    # Send WM_DELETE_WINDOW only to the fixture PID on this isolated display.
    x = C.CDLL("libX11.so.6")
    x.XOpenDisplay.restype = C.c_void_p
    display = C.c_void_p(x.XOpenDisplay(None))
    if not display:
        raise RuntimeError("No test display")
    x.XInternAtom.restype = C.c_ulong

    class ClientMessage(C.Structure):
        _fields_ = [("type", C.c_int), ("serial", C.c_ulong), ("send", C.c_int),
                    ("display", C.c_void_p), ("window", C.c_ulong), ("atom", C.c_ulong),
                    ("format", C.c_int), ("data", C.c_long * 5)]

    event = ClientMessage(type=33, display=display, window=window, format=32,
                          atom=x.XInternAtom(display, b"WM_PROTOCOLS", 0))
    event.data[0] = x.XInternAtom(display, b"WM_DELETE_WINDOW", 0)
    x.XSendEvent(display, C.c_ulong(window), 0, 0, C.byref(event))
    x.XCloseDisplay(display)


def run(binary, cwd, env, ready):
    with subprocess.Popen([binary, *(["--play"] if ready else [])], env=env, cwd=cwd) as child:
        try:
            deadline = time.monotonic() + 45
            while time.monotonic() < deadline:
                if ready and ready.exists():
                    ready.with_suffix(".ack").touch()
                    break
                if child.poll() is not None:
                    raise RuntimeError(f"Launcher exited before readiness ({child.returncode})")
                # Wait for the shared webview to request setup via IPC. A blank
                # GTK window alone does not prove the frontend initialized.
                if not ready and (Path(env["HOME"]) / "ui-check").exists():
                    info = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
                    found = re.findall(r'^\s*(0x[0-9a-f]+) "VODKA":', info, re.M)
                    for window in found:
                        prop = subprocess.check_output(["xprop", "-id", window, "_NET_WM_PID"], text=True)
                        if prop.strip().endswith(f"= {child.pid}"):
                            close_window(int(window, 16))
                            break
                    else:
                        time.sleep(0.1)
                        continue
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError("Timed out waiting for launcher readiness")
            if child.wait(timeout=20) != 0:
                raise RuntimeError("Launcher failed to shut down cleanly")
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()


def smoke(args, base):
    stage = base / "staged"
    for name in package.REQUIRED:
        path = stage / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if name.startswith("linux/"):
            shutil.copyfile(ROOT / name, path)
        else:
            path.write_bytes(b"fixture")
    (stage / "vodka.exe").write_bytes(f"VODKA-BUILD-ID:{args.build_id};".encode())
    (stage / "shader-replace").mkdir()
    (stage / "shader-replace/1234567890abcdef.pixel.dxil").write_bytes(b"fixture")
    output = base / "vodka-linux-x86_64.tar.gz"
    version = json.loads((ROOT / "launcher/package.json").read_text())["version"]
    package.package(stage, output, args.native, args.sha256, args.commit, version, args.build_id)
    with tarfile.open(output) as archive:
        # Only the allowlisted, freshly generated archive above is extracted.
        for item in archive:
            if item.isfile():
                dest = base / item.name
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(archive.extractfile(item).read())
                dest.chmod(item.mode)
    install = base / "vodka"
    launcher = install / "vodka-launcher"
    if launcher.read_bytes() != args.native.read_bytes():
        raise RuntimeError("ELF changed during packaging")
    # Substitute a fixture compiler digest in this extracted test copy only.
    common = install / "linux/common.sh"
    compiler = b"fixture compiler"
    common.write_text(re.sub(r"(?m)^    compiler_sha=[a-f0-9]{64}$",
                             "    compiler_sha=" + hashlib.sha256(compiler).hexdigest(), common.read_text()))
    (install / "d3dcompiler_47.dll").write_bytes(compiler)
    home = base / "isolated home"
    tools = home / "bin"
    tools.mkdir(parents=True)
    game = home / "fixture.exe"
    game.write_bytes(b"fixture")
    ready = home / "ready"
    (tools / "proton").write_text("#!/bin/sh\nexit 99\n")
    (tools / "umu-run").write_text("""#!/bin/bash
set -eu
[[ $1 == *'\\vodka.exe' && $2 == run && $3 == *'\\fixture.exe' && $4 == --execute ]]
[[ $LARP_LOG_FILE == *'\\vodka\\last-run.log' ]]
touch "$HOME/ready"
for _ in {1..200}; do
    if [[ -f $HOME/ready.ack ]]; then exit 0; fi
    sleep .1
done
exit 88
""")
    for tool in tools.iterdir():
        tool.chmod(0o755)
    runtime = home / "runtime"
    runtime.mkdir(mode=0o700)
    env = {key: os.environ[key] for key in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "XAUTHORITY", "LANG")
           if key in os.environ}
    env.update(HOME=str(home), PATH=f"{tools}:/usr/bin:/bin", XDG_CONFIG_HOME=str(home / "config"),
               XDG_RUNTIME_DIR=str(runtime), XDG_CACHE_HOME=str(home / "cache"),
               XDG_DATA_HOME=str(home / "data"), VODKA_RUNNER="proton", PROTONPATH=str(tools),
               LARP_GAME_EXE=str(game), GDK_BACKEND="x11", LIBGL_ALWAYS_SOFTWARE="1",
               WEBKIT_DISABLE_DMABUF_RENDERER="1", NO_AT_BRIDGE="1")
    if os.getuid() == 0:
        # Only the disposable root WSL fixture lacks an unprivileged WebKit sandbox.
        env["WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS"] = "1"
    headless = env.copy()
    headless.pop("DISPLAY", None)
    result = subprocess.run([launcher], cwd=base, env=headless, capture_output=True, timeout=10)
    if result.returncode != 1 or b"graphical desktop session" not in result.stderr:
        raise RuntimeError(f"Expected a missing display diagnostic, got {result.stderr!r}")
    run(launcher, base, env, ready)
    setup = install / "linux/setup.sh"
    setup.write_text('if [[ $1 == --check ]]; then touch "$HOME/ui-check"; fi\n' + setup.read_text())
    run(launcher, base, env, None)
    print("Extracted Tauri launcher passed fake quick play, webview setup and window close.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("native", type=Path)
    parser.add_argument("commit")
    parser.add_argument("build_id")
    parser.add_argument("sha256")
    with tempfile.TemporaryDirectory(prefix="VODKA smoke ") as temporary:
        smoke(parser.parse_args(), Path(temporary))
