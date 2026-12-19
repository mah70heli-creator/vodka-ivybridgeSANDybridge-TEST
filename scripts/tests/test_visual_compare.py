"""Synthetic PNG fixtures for the developer visual comparison CLI."""

from contextlib import redirect_stderr
import hashlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import visual_compare


class VisualCompareTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.args = []
        for role in ("reference", "control", "candidate"):
            directory = self.root / role
            directory.mkdir()
            self.args.extend(["--" + role, str(directory)])
        self.base = np.full((67, 101, 3), 128, dtype=np.uint8)

    def write(self, name, candidate, control=None, reference=None):
        Image.fromarray(self.base if reference is None else reference).save(self.root / "reference" / name)
        Image.fromarray(self.base if control is None else control).save(self.root / "control" / name)
        Image.fromarray(candidate).save(self.root / "candidate" / name)

    def report(self, sequence=False, code=0):
        out = self.root / ("sequence" if sequence else "points")
        args = self.args + ["--out", str(out)]
        if sequence:
            args.append("--sequence")
        self.assertEqual(visual_compare.main(args), code)
        report = json.loads((out / "report.json").read_text(encoding="utf-8"))
        self.assertEqual(report["complete"], code == 0)
        self.assertTrue(report["human_review_required"])
        self.assertEqual(report["sequence"], sequence)
        return report

    def test_identical_and_no_overwrite(self):
        self.write("010.png", self.base)
        report = self.report()
        self.assertEqual(report["flags"], [])
        frame, = report["frames"]
        self.assertEqual(frame["candidate"], {"mae_rgb": 0, "ssim_luma": 1})
        self.assertEqual(frame["candidate"], frame["control"])
        out = self.root / "points"
        with Image.open(out / frame["heatmap"]) as heat:
            self.assertIsNone(heat.getbbox())
        with redirect_stderr(io.StringIO()):
            self.assertEqual(visual_compare.main(self.args + ["--out", str(out)]), 2)
        self.assertEqual(json.loads((out / "report.json").read_text(encoding="utf-8")), report)

    def test_normal_noise_and_repeatable_control_variation(self):
        rng = np.random.default_rng(12)
        control, candidate = rng.integers(125, 132, size=(2, *self.base.shape), dtype=np.uint8)
        control[8:16, 8:16] = 170
        candidate[8:16, 8:16] = 171
        self.write("010.png", candidate, control)
        report = self.report()
        self.assertEqual(report["flags"], [])
        self.assertGreater(report["frames"][0]["control"]["mae_rgb"], 0)

    def test_local_shadow_and_partial_edge_window(self):
        candidate = self.base.copy()
        candidate[-3:, -5:] = 108
        self.write("010.png", candidate, self.base + 1)
        frame, = self.report()["frames"]
        self.assertEqual(frame["flags"], ["local_change"])
        self.assertEqual(frame["local"]["worst_box_xyxy"], [96, 64, 101, 67])
        self.assertEqual(frame["local"]["flagged_windows"], 1)
        self.assertAlmostEqual(frame["candidate"]["mae_rgb"], 300 / (67 * 101))
        with Image.open(self.root / "points" / frame["heatmap"]) as heat:
            self.assertEqual(heat.size, (101, 67))
            self.assertEqual(heat.getpixel((100, 66)), 19 * 8)
            self.assertEqual(heat.getpixel((0, 0)), 0)
        with Image.open(self.root / "points" / frame["side_by_side"]) as strip:
            self.assertEqual(strip.size, (303, 67))
            self.assertEqual([strip.getpixel((x, 66))[0] for x in (100, 201, 302)], [128, 129, 108])

    def test_candidate_and_control_scene_mismatch(self):
        self.write("011.png", self.base, np.zeros_like(self.base))
        self.write("010.png", 255 - np.zeros_like(self.base))
        first, second = self.report()["frames"]
        self.assertEqual(first["name"], "010.png")
        self.assertIn("candidate_scene_mismatch", first["flags"])
        self.assertIn("global_change", first["flags"])
        self.assertLess(first["candidate"]["ssim_luma"], 0.9)
        self.assertEqual(second["flags"], ["control_scene_mismatch"])

    def test_invalid_points_are_reported_and_break_adjacency(self):
        for i in range(5):
            self.write(f"{i}.png", self.base)
        (self.root / "control" / "1.png").unlink()
        (self.root / "candidate" / "2.png").write_bytes(b"broken")
        Image.fromarray(self.base[:10]).save(self.root / "reference" / "3.png")
        report = self.report(sequence=True, code=2)
        self.assertEqual(report["flags"], ["invalid_png", "missing_frame", "size_mismatch"])
        self.assertEqual([e["name"] for e in report["errors"]], ["1.png", "2.png", "3.png"])
        self.assertEqual([f["name"] for f in report["frames"]], ["0.png", "4.png"])
        self.assertNotIn("temporal", report["frames"][1])

    def test_empty_and_missing_input(self):
        self.assertEqual(self.report(code=2)["flags"], ["invalid_input"])
        (self.root / "control").rmdir()
        report = self.report(sequence=True, code=2)
        self.assertEqual(report["errors"][0]["role"], "control")

    def test_sequence_compares_signed_changes_only_on_request(self):
        self.write("010.png", self.base - 8)
        self.write("011.png", self.base + 8)
        self.write("012.png", self.base + 12, self.base + 4, self.base + 4)
        stills = self.report()
        self.assertNotIn("temporal_change", stills["flags"])
        self.assertTrue(all("temporal" not in frame for frame in stills["frames"]))
        first, second, third = self.report(sequence=True)["frames"]
        self.assertNotIn("temporal", first)
        self.assertIn("temporal_change", second["flags"])
        self.assertEqual(second["temporal"]["from"], "010.png")
        self.assertEqual(second["temporal"]["candidate"]["mae_rgb"], 16)
        self.assertNotIn("temporal_change", third["flags"])
        self.assertEqual(third["temporal"]["candidate"]["mae_rgb"], 0)

    def captures(self):
        self.args.append("--require-metadata")
        for name in ("001.png", "002.png"):
            self.write(name, self.base)
        for role in visual_compare.ROLES:
            folder = self.root / role
            meta = dict(run_id=role, build_sha256=("f" if role == "candidate" else "a") * 64,
                        ready=True, draw_samples=[[5.0, 5876, 0, 0, 0]],
                        settings={"resolution": [101, 67]}, frames={})
            for i, name in enumerate(("001.png", "002.png")):
                digest = hashlib.sha256((folder / name).read_bytes()).hexdigest()
                meta["frames"][name] = dict(present=123 + i, event="turn", sha256=digest)
            (folder / "run.json").write_text(json.dumps(meta))

    def test_metadata_rejects_skipped_presents_and_incomplete_rendering(self):
        self.captures()
        self.assertFalse(self.report()["flags"])
        for role in ("candidate", "control"):
            path = self.root / role / "run.json"
            data = json.loads(path.read_text())
            if role == "control":
                data["frames"]["002.png"]["present"] += 1
            else:
                data["ready"] = False
            path.write_text(json.dumps(data))
        report = self.report(sequence=True, code=2)
        self.assertEqual({e["role"] for e in report["errors"]}, {"candidate", "control"})

    def test_late_render_loss_overrides_clean_startup(self):
        clean = [7.849, 5267, 0, 0, 0]
        for last in ([13.052, 8879, 6, 0, 10], [27.957, 7953, 0, 6, 0],
                     [15, 8000, 0, 0, 1], [15, 8000, 1, 0, 0], [15, 0, 0, 0, 0],
                     clean, [float("nan"), 10, 0, 0, 0], [15, 2000, False, 0, 0], []):
            with self.subTest(last=last), self.assertRaises(ValueError):
                visual_compare.check_rendering(dict(ready=True, draw_samples=[clean, last]), self.root)
        with self.assertRaises(ValueError):
            visual_compare.check_rendering(dict(ready=True), self.root)

    def test_unrounded_drop_rejects_rounded_zero_and_bad_interval_logs(self):
        self.captures()
        folder = self.root / "candidate"
        meta = json.loads((folder / "run.json").read_text())
        meta["require_interval_totals"] = True
        (folder / "run.json").write_text(json.dumps(meta))
        samples = folder / "intervals.log"
        line = ("2026-12-13T04:57:57.737447Z INFO larp_gpu::visual: capture: "
                "render interval totals frames=60 pending=0 dropped_count=0 indirect_count=0\n")
        second = line.replace("57.737447", "58.740000")
        for bad in ("", line.replace("pending=0", ""), line.replace("frames=60", "frames=0"),
                    line.replace("pending=0", "pending=1"), "wrong event"):
            samples.write_text(bad)
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                visual_compare.check_rendering(meta, folder)
        samples.write_text(line + second)
        self.assertEqual(self.report()["capture_metadata"]["candidate"]["intervals_checked"], 2)
        samples.write_text(line + second.replace("dropped_count=0", "dropped_count=1"))
        report = self.report(sequence=True, code=2)
        self.assertIn("incomplete rendering in interval 2", report["errors"][0]["reason"])

    def test_incomplete_or_repeated_intervals_cannot_certify_a_run(self):
        meta = dict(ready=True, draw_samples=[[5, 500, 0, 0, 0]],
                    interval_review=dict(intervals=2, frames=90))
        line = ("2026-12-13T04:57:01Z INFO larp_gpu::visual: capture: "
                "render interval totals frames=45 pending=0 dropped_count=0 indirect_count=0\n")
        for next_time in ("00", "01", "03", None):
            with self.subTest(next_time=next_time), self.assertRaises(ValueError):
                second = line.replace("01Z", next_time + "Z") if next_time else ""
                (self.root / "intervals.log").write_text(line + second)
                visual_compare.check_rendering(meta, self.root)
        (self.root / "intervals.log").write_text(line + line.replace("01Z", "02Z"))
        visual_compare.check_rendering(meta, self.root)
        self.assertEqual(meta["interval_frames_checked"], 90)

    def test_unchanged_executable_with_different_replacements_is_not_a_control(self):
        self.captures()
        path = self.root / "control" / "run.json"
        data = json.loads(path.read_text())
        data["replacements_sha256"] = "b" * 64
        path.write_text(json.dumps(data))
        self.assertIn("control_replacements_mismatch", self.report(code=2)["flags"])

    def test_mismatched_runs_and_tampered_frame_rejected(self):
        self.captures()
        path = self.root / "control" / "run.json"
        data = json.loads(path.read_text())
        data.update(run_id="reference", build_sha256="3" * 64, settings={"rt": False})
        data["frames"]["002.png"]["event"] = "different"
        path.write_text(json.dumps(data))
        self.assertEqual(set(self.report(code=2)["flags"]),
                         {"reused_capture", "control_build_mismatch", "settings_mismatch", "event_mismatch"})
        Image.fromarray(self.base + 1).save(self.root / "candidate" / "001.png")
        self.assertIn("invalid_capture", self.report(sequence=True, code=2)["flags"])


if __name__ == "__main__":
    unittest.main()
