#!/usr/bin/env python3
"""Repack a staged VODKA Windows portable release for x86-64 Linux."""

import argparse
import gzip
import hashlib
import io
import os
from pathlib import Path
import re
import stat
import tarfile
import tempfile


# Keep this list in sync with scripts/build-release.ps1. Never archive an
# entire installation, which can contain saves, prefixes and downloaded DLLs.
REQUIRED = (
    "vodka.exe", "LICENSE", "README.md", "CHANGELOG.md",
    "licenses/Archivo-OFL.txt",
    "licenses/D3D12MA-LICENSE.txt", "licenses/D3D12MA-NOTICES.txt",
    "licenses/NIS-LICENSE.txt", "licenses/VI-Ultrawide-CREDITS.txt",
    "linux/common.sh", "linux/run.sh", "linux/setup.sh",
    "linux/README.md",
)
SHADER = re.compile(r"[0-9a-f]{16}\.(compute|pixel|vertex|mesh)\.(dxil|views|interface|cbvs|srvs|tsrvs|tuavs)")
SHADOW = "191ecaed66eea3b1.compute.dxil"
LAUNCHER = "vodka-launcher"


def checked(path: Path, *, directory: bool = False) -> Path:
    info = path.lstat()
    # Windows junctions can redirect a whole directory without being symlinks.
    if os.name == "nt" and info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"Cannot package a link or reparse point: {path}")
    if directory:
        if not stat.S_ISDIR(info.st_mode):
            raise ValueError(f"Expected a directory: {path}")
    elif not stat.S_ISREG(info.st_mode) or not info.st_size:
        raise ValueError(f"Expected a nonempty regular file: {path}")
    return path


BUILD = re.compile(rb"VODKA-BUILD-ID:([^;\x00]{1,96});")
SOURCE = re.compile(rb"VODKA-SOURCE:([^;\x00]{1,128});")


def check_identity(blob: bytes, build_id: str) -> None:
    if set(BUILD.findall(blob)) != {build_id.encode("ascii")}:
        raise ValueError("Missing or mismatched VODKA build ID")


def native_digest(blob: bytes, sha256: str, commit: str, version: str, build_id: str) -> None:
    if not re.fullmatch("[a-f0-9]{40}", commit) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Invalid source revision or version")
    if not re.fullmatch(commit[:12] + "-[0-9]{14}", build_id):
        raise ValueError("Invalid build ID for the selected commit")
    if (len(blob) < 64 or blob[:7] != b"\x7fELF\x02\x01\x01"
            or blob[16:18] not in (b"\x02\x00", b"\x03\x00") or blob[18:20] != b"\x3e\x00"):
        raise ValueError("Expected an ELF64 little-endian x86-64 Linux executable")
    check_identity(blob, build_id)
    expected = f"{commit}:{version}".encode("ascii")
    if set(SOURCE.findall(blob)) != {expected}:
        raise ValueError("Linux launcher source commit or version mismatch")
    if hashlib.sha256(blob).hexdigest() != sha256.lower():
        raise ValueError("Linux launcher SHA-256 mismatch")


def payload(root: Path) -> dict[str, Path]:
    checked(root, directory=True)
    for folder in ("linux", "licenses", "shader-replace"):
        checked(root / folder, directory=True)
    shaders = root / "shader-replace"
    names = [p.name for p in shaders.iterdir() if SHADER.fullmatch(p.name)]
    if not any(name.endswith(".dxil") for name in names):
        raise ValueError(f"No compiled replacement shaders in {shaders}")
    if SHADOW in names:
        checked(shaders / "nvidia-od", directory=True)
        names.append(f"nvidia-od/{SHADOW}")
    files = {name: checked(root / name) for name in REQUIRED}
    for name in sorted(names):
        files[f"shader-replace/{name}"] = checked(shaders / name)
    return files


def write_archive(archive: tarfile.TarFile, files: dict[str, Path]) -> None:
    # TarInfo defaults to uid/gid and mtime zero. Synthesize modes even on
    # Windows, where extracting the portable ZIP loses Unix execute bits.
    for folder in sorted({f"vodka/{name}".rsplit("/", 1)[0] for name in files}):
        item = tarfile.TarInfo(folder)
        item.type = tarfile.DIRTYPE
        item.mode = 0o755
        archive.addfile(item)
    for name, path in files.items():
        item = tarfile.TarInfo(f"vodka/{name}")
        if name.endswith(".sh"):
            script = path.read_bytes().replace(b"\r\n", b"\n")
            item.size = len(script)
            item.mode = 0o755
            archive.addfile(item, io.BytesIO(script))
        else:
            with path.open("rb") as stream:
                item.size = os.fstat(stream.fileno()).st_size
                item.mode = 0o755 if name == LAUNCHER else 0o644
                archive.addfile(item, stream)


def package(root: Path, output: Path, native: Path, sha256: str,
            commit: str, version: str, build_id: str) -> None:
    native_digest(checked(native).read_bytes(), sha256, commit, version, build_id)
    files = payload(root)
    check_identity(files["vodka.exe"].read_bytes(), build_id)
    files[LAUNCHER] = native
    if native.resolve() == output.resolve():
        raise ValueError("Choose a separate output for the Linux archive")
    if root.resolve() in output.resolve().parents:
        raise ValueError("Choose an archive path outside the portable directory")
    staging = tempfile.NamedTemporaryFile(dir=output.parent, delete=False)
    temp = Path(staging.name)
    try:
        # Suppress the staging filename and timestamp in the gzip header.
        with staging as stream, gzip.GzipFile(
            filename="", mode="wb", fileobj=stream, mtime=0, compresslevel=6
        ) as compressed, tarfile.open(
            fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT
        ) as archive:
            write_archive(archive, files)
        # Verify the bytes that will ship, including a change during staging.
        with tarfile.open(temp, mode="r:gz") as archive:
            for name in ("vodka.exe", LAUNCHER):
                item = archive.getmember(f"vodka/{name}")
                if not item.isfile() or item.mode != (0o755 if name == LAUNCHER else 0o644):
                    raise ValueError(f"Invalid archived mode for {name}")
                blob = archive.extractfile(item).read()
                if name == LAUNCHER:
                    native_digest(blob, sha256, commit, version, build_id)
                else:
                    check_identity(blob, build_id)
        temp.replace(output)
    finally:
        temp.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("portable", type=Path, help="extracted vodka-win64.zip directory")
    parser.add_argument("output", type=Path, help="destination .tar.gz file")
    parser.add_argument("--native", type=Path, required=True, help="Tauri launcher from the matching Linux build")
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--build-id", required=True)
    args = parser.parse_args()
    try:
        package(args.portable, args.output, args.native, args.sha256, args.commit, args.version, args.build_id)
    except (OSError, ValueError, tarfile.TarError) as error:
        parser.error(str(error))
