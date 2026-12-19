"""Offline archive tests. All inputs other than the packager are fixtures."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest


SHADOW = "191ecaed66eea3b1.compute.dxil"
SHADERS = (
    f"shader-replace/{SHADOW}",
    f"shader-replace/nvidia-od/{SHADOW}",
    "shader-replace/0123456789abcdef.pixel.dxil",
    "shader-replace/0123456789abcdef.pixel.views",
    "shader-replace/0123456789abcdef.pixel.interface",
)
FILES = (
    "LICENSE", "CHANGELOG.md", "README.md", "vodka.exe",
    "licenses/Archivo-OFL.txt",
    "licenses/D3D12MA-LICENSE.txt", "licenses/D3D12MA-NOTICES.txt",
    "licenses/NIS-LICENSE.txt", "licenses/VI-Ultrawide-CREDITS.txt", "linux/README.md",
    "linux/common.sh", "linux/run.sh", "linux/setup.sh", *SHADERS,
)


class PackageTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="Linux package & test ")
        self.addCleanup(scratch.cleanup)
        self.base = Path(scratch.name)
        self.portable = self.base / "Windows package"
        self.output = self.base / "vodka-linux-x86_64.tar.gz"
        self.command = self.base / "package.py"
        shutil.copyfile(Path(__file__).resolve().parents[1] / "package.py", self.command)
        for name in FILES:
            file = self.portable / name
            file.parent.mkdir(exist_ok=True, parents=True)
            file.write_bytes(name.encode() + b"\r\n")

        self.args = self.launcher_args()
        self.launcher = self.args[1]

    def package(self, *extra, success=True, args=None):
        if args is None:
            args = self.args
        result = subprocess.run(
            [sys.executable, "-B", self.command, self.portable, self.output, *args, *extra],
            capture_output=True, text=True, cwd=self.portable,
        )
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn("Traceback", result.stderr)

    def launcher_args(self):
        path = self.base / "native launcher"
        commit = "a" * 40
        build = commit[:12] + "-20260101000000"
        marker = f"VODKA-BUILD-ID:{build};".encode()
        (self.portable / "vodka.exe").write_bytes(marker)
        header = b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + b"\x03\x00\x3e\x00"
        source = f"VODKA-SOURCE:{commit}:1.2.3;".encode()
        path.write_bytes(header.ljust(64, b"\0") + marker + b"\r\n\0" + source)
        return ["--native", path, "--commit", commit, "--version", "1.2.3",
                "--build-id", build, "--sha256", hashlib.sha256(path.read_bytes()).hexdigest()]

    def test_tauri_is_the_only_entry_and_is_byte_exact(self):
        self.package()
        with tarfile.open(self.output) as archive:
            item = archive.getmember("vodka/vodka-launcher")
            self.assertEqual((item.mode, item.uid, item.gid, item.mtime), (0o755, 0, 0, 0))
            self.assertEqual(archive.extractfile(item).read(), self.launcher.read_bytes())
            self.assertEqual([n for n in archive.getnames() if "launcher" in n], [item.name])
            self.assertNotIn("vodka/vodka-launcher.exe", archive.getnames())

    def test_missing_launcher_arguments_preserve_previous_archive(self):
        self.output.write_bytes(b"previous")
        for args in ([], self.args[:2], self.args[2:]):
            self.package(args=args, success=False)
        self.assertEqual(self.output.read_bytes(), b"previous")

    def test_bad_launchers_never_replace_a_previous_archive(self):
        args = self.args
        self.output.write_bytes(b"previous")
        path = args[1]
        blob = path.read_bytes()
        for bad in (blob[:17], blob.replace(b"ELF", b"BAD"), blob.replace(b"\x3e\0", b"\xb7\0"),
                    blob.replace(b"\x02\x01", b"\x01\x02"), blob.replace(b"BUILD-ID", b"missing"),
                    blob.replace(b"20260101", b"20261231"), blob.replace(b"1.2.3", b"1.2.4"),
                    blob + b"VODKA-BUILD-ID:bbbbbbbbbbbb-20260101000000;"):
            path.write_bytes(bad)
            self.package(args=[*args[:-1], hashlib.sha256(bad).hexdigest()], success=False)
        path.write_bytes(blob)
        self.package(args=[*args[:-1], "0" * 64], success=False)
        self.package("--commit", "a" * 12 + "b" * 28, success=False)
        (self.portable / "vodka.exe").write_bytes(b"stale")
        self.package(success=False)
        path.unlink()
        self.package(success=False)
        self.assertEqual(self.output.read_bytes(), b"previous")

    @unittest.skipUnless(sys.platform == "linux", "requires Unix filesystem links")
    def test_native_link_is_rejected(self):
        other = self.base / "other"
        self.launcher.rename(other)
        self.launcher.symlink_to(other)
        self.package(success=False)
        self.assertFalse(self.output.exists())

    def test_promoted_sidecars_ship_with_their_shader(self):
        stem = "shader-replace/0123456789abcdef.pixel."
        extensions = ("dxil", "views", "interface", "cbvs", "srvs", "tsrvs", "tuavs")
        for ext in extensions[3:]:
            (self.portable / (stem + ext)).write_bytes(ext.encode())
        self.package()
        with tarfile.open(self.output) as archive:
            for ext in extensions:
                name = stem + ext
                self.assertEqual(archive.extractfile("vodka/" + name).read(),
                                 (self.portable / name).read_bytes())

    def test_payload_and_modes(self):
        for name in (
            "vodka-launcher.exe", "launcher-config.json", "d3dcompiler_47.dll",
            "linux/unrelated.py", "linux/build.sh", "licenses/unrelated.txt",
            "shader-replace/nvidia-od/bbbbbbbbbbbbbbbb.compute.dxil",
            "shader-replace/old.pdb", "cache/compiled.dxil", "data/save",
        ):
            file = self.portable / name
            file.parent.mkdir(exist_ok=True)
            file.write_bytes(b"excluded")
        self.package()
        with tarfile.open(self.output) as archive:
            regular = [member.name for member in archive if member.isfile()]
            self.assertCountEqual(
                regular,
                ["vodka/" + name for name in (*FILES, "vodka-launcher")],
            )
            for item in archive:
                self.assertEqual((item.uid, item.gid, item.mtime), (0, 0, 0))
                if item.isdir():
                    self.assertEqual(item.mode, 0o755)
                    continue
                self.assertTrue(item.isfile())
                name = item.name.removeprefix("vodka/")
                executable = name.endswith(".sh") or name == "vodka-launcher"
                self.assertEqual(item.mode, 0o755 if executable else 0o644)
                content = archive.extractfile(item).read()
                if name.endswith(".sh"):
                    self.assertNotIn(b"\r", content)
                elif name == "vodka-launcher":
                    self.assertEqual(content, self.launcher.read_bytes())
                else:
                    self.assertEqual(content, (self.portable / name).read_bytes())

    def test_deterministic(self):
        self.package()
        expected = self.output.read_bytes()
        for name in FILES:
            os.utime(self.portable / name, (1234567890, 1234567890))
        self.output = self.base / "other-name.tar.gz"
        self.package()
        self.assertEqual(self.output.read_bytes(), expected)

    def test_incomplete_input_preserves_previous_release(self):
        self.output.write_bytes(b"previous")
        for path in (self.portable / SHADERS[1], self.portable / "licenses/Archivo-OFL.txt",
                     self.portable / "vodka.exe", self.launcher):
            with self.subTest(path=path):
                data = path.read_bytes()
                path.unlink()
                self.package(success=False)
                self.assertEqual(self.output.read_bytes(), b"previous")
                path.write_bytes(data)

    def test_missing_base_shader_is_rejected(self):
        for name in SHADERS:
            if name.endswith(".dxil") and "/nvidia-od/" not in name:
                (self.portable / name).unlink()
        self.package(success=False)
        self.assertFalse(self.output.exists())

    @unittest.skipUnless(sys.platform == "linux", "requires Unix filesystem links")
    def test_rejects_links_in_selected_paths(self):
        for name in ("linux/run.sh", "shader-replace/nvidia-od", "licenses"):
            with self.subTest(name=name):
                src = self.portable / name
                outside = self.base / src.name
                src.rename(outside)
                src.symlink_to(outside, target_is_directory=outside.is_dir())
                self.package(success=False)
                self.assertFalse(self.output.exists())
                src.unlink()
                outside.rename(src)
