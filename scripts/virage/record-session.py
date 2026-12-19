"""Keep the pinned recorder alive for a clean stop after the last measured pass."""
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "evidence"))
import proof
import telemetry


def post_window(lines, pid, end):
    for line in lines:
        if telemetry.MARKER.encode() in line:
            row = proof.loads(telemetry.ANSI.sub("", line.decode()).split(telemetry.MARKER, 1)[1])
            if row["event"] == "sample" and row["pid"] == pid and row["qpcNs"] > end:
                return True
    return False


def finish(game, run, end):
    # The pinned recorder otherwise terminates the game immediately in finally.
    deadline = time.monotonic() + 8
    with (run / "victory.log").open("rb") as log:
        partial = b""
        while True:
            proof.require(game.poll() is None, "game exited before post-window close")
            lines = (partial + log.read()).split(b"\n")
            partial = lines.pop()
            if post_window(lines, game.pid, end):
                break
            proof.require(time.monotonic() < deadline, "missing final sample")
            time.sleep(.1)
    identity = proof.read(run.parent / "process.json")
    proof.require(identity["pid"] == game.pid, "foreign process")
    pid, birth = int(game.pid), int(identity["fileTime"])
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                    f"$p=Get-Process -Id {pid} -ErrorAction Stop; if ($p.StartTime.ToFileTimeUtc() -ne {birth} "
                    "-or -not $p.CloseMainWindow()) { exit 2 }"], check=True, timeout=15)
    status = game.wait(timeout=45)
    proof.atomic(run / "game-exit.json", dict(pid=pid, exitCode=status))
    proof.require(status == 0, "game exit")


def main():
    sys.path.insert(0, sys.argv.pop(1))
    from virage import record
    original = record.wait_for_scenario

    def measured(game, run, args, passes, monitor, report):
        disturbed = original(game, run, args, passes, monitor, report)
        finish(game, run, report["capture_end_qpc_ns"])
        return disturbed

    record.wait_for_scenario = measured
    return record.main()


if __name__ == "__main__":
    raise SystemExit(main())
