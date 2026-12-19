"""CPU-only synthetic replay tests. Run from the checkout with unittest."""

from contextlib import redirect_stderr, redirect_stdout
import csv
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import replay_stats


HEADER = (
    "phase,block,slot,variant,ticks,frequency,match,clock_mhz,vram_used_mib,"
    "vram_budget_mib,capture_hash,shader_hash"
)


def fixture(aa=8, ab=8, candidate=90):
    rows = []
    for phase, count in (("aa", aa), ("ab", ab)):
        for block in range(count):
            for slot, variant in enumerate("BAAB" if block % 2 else "ABBA"):
                new = phase == "ab" and variant == "B"
                rows.append(dict(
                    phase=phase, block=block, slot=slot, variant=variant,
                    ticks=candidate if new else 100, frequency=2_000_000,
                    match=1, clock_mhz=2000, vram_used_mib=500, vram_budget_mib=1000,
                    capture_hash="c" * 64, shader_hash=("b" if new else "a") * 64,
                ))
    return rows


def stream(rows):
    text = io.StringIO()
    writer = csv.DictWriter(text, fieldnames=HEADER.split(","))
    writer.writeheader()
    writer.writerows(rows)
    text.seek(0)
    return text


def report(rows):
    return replay_stats.analyze(stream(rows))


class ReplayStatsTests(unittest.TestCase):
    def test_balanced_pairs_and_units(self):
        result = report(fixture(ab=10))
        self.assertEqual(result["flags"], [])
        self.assertEqual(result["aa"]["p95_abs_change_pct"], 0)
        self.assertEqual(result["ab"]["samples"], 40)
        self.assertEqual(result["ab"]["dispatch_us"]["B"]["median"], 45)
        self.assertEqual(result["ab"]["median_change_pct"], -10)
        self.assertEqual(result["ab"]["interval_95_pct"], [-10, -10])
        self.assertEqual(result["raw_b_time_direction"], "shorter")
        self.assertEqual(result["verdict"], "shorter")
        self.assertEqual(report(fixture(candidate=110))["raw_b_time_direction"], "longer")

    def test_paired_ratios_preserve_outliers_and_varying_baselines(self):
        rows = fixture()
        for row in rows[32:]:
            row["ticks"] *= row["block"] + 1
        rows[33]["ticks"] = 1_000_000
        result = report(rows)
        self.assertEqual(result, report(rows))
        self.assertEqual(result["ab"]["block_change_pct"], [499945] + [-10] * 7)
        self.assertEqual(result["ab"]["dispatch_us"]["B"]["max"], 500_000)
        self.assertEqual(result["ab"]["median_change_pct"], -10)

    def test_order_disagreement_and_aa_noise(self):
        rows = fixture()
        for row in rows[32:]:
            if row["block"] % 2 and row["variant"] == "B":
                row["ticks"] = 102
        result = report(rows)
        self.assertEqual(result["ab"]["abba_minus_baab_pp"], -12)
        self.assertEqual(result["ab"]["interval_95_pct"], [-4, -4])
        self.assertIn("ab_direction_uncertain", result["flags"])

        rows = fixture()
        for row in rows[:32]:
            if row["variant"] == "B":
                row["ticks"] = 110
        result = report(rows)
        self.assertEqual(result["aa"]["p95_abs_change_pct"], 10)
        self.assertEqual(result["raw_b_time_direction"], "uncertain")

    def test_bootstrap_spanning_zero_and_small_samples(self):
        rows = fixture()
        for row in rows[32:]:
            if row["block"] >= 5 and row["variant"] == "B":
                row["ticks"] = 120
        result = report(rows)
        self.assertEqual(result["ab"]["interval_95_pct"], [-10, 20])
        self.assertIn("ab_direction_uncertain", result["flags"])
        result = report(fixture(aa=2))
        self.assertIn("aa_few_blocks", result["flags"])
        self.assertEqual(result["raw_b_time_direction"], "uncertain")

    def test_missing_and_partial_telemetry(self):
        rows = fixture()
        for row in rows[:32]:
            row.update(clock_mhz="", vram_used_mib="", vram_budget_mib="")
        rows[-1].update(clock_mhz="", vram_budget_mib="")
        result = report(rows)
        self.assertIsNone(result["aa"]["clock_median_change_pct"])
        self.assertIsNone(result["aa"]["peak_vram_budget_pct"])
        self.assertEqual(result["ab"]["clock_complete_blocks"], 7)
        self.assertEqual(result["ab"]["vram_complete_samples"], 31)
        self.assertEqual(result["verdict"], "inconclusive")
        self.assertEqual(result["ab"]["median_change_pct"], -10)
        for phase in ("aa", "ab"):
            self.assertIn(phase + "_clock_incomplete", result["flags"])
            self.assertIn(phase + "_vram_incomplete", result["flags"])

    def test_pressure_and_clock_imbalance(self):
        rows = fixture()
        for row in rows[32:]:
            if row["variant"] == "B":
                row["clock_mhz"] = 1960
        rows[-1]["vram_used_mib"] = 1050
        result = report(rows)
        self.assertEqual(result["ab"]["clock_median_change_pct"], -2)
        self.assertEqual(result["ab"]["peak_vram_budget_pct"], 105)
        self.assertIn("ab_clock_imbalance", result["flags"])
        self.assertIn("ab_memory_pressure", result["flags"])

    def test_clock_ramp_between_phases_can_hide_in_balanced_pairs(self):
        rows = fixture()
        for row in rows[:32]:
            row["clock_mhz"] = 210
        result = report(rows)
        self.assertEqual(result["aa"]["clock_range_mhz"], [210, 210])
        self.assertEqual(result["ab"]["clock_p95_abs_change_pct"], 0)
        self.assertEqual(result["verdict"], "inconclusive")
        self.assertIn("clock_drift", result["flags"])

    def test_invalid_rows_and_inconsistent_identity(self):
        for field, value in (
            ("block", 3), ("slot", 0), ("phase", "aa"), ("variant", "A"),
            ("ticks", 0), ("ticks", -1), ("ticks", 2**64), ("ticks", "1.0"),
            ("frequency", 0), ("frequency", 1), ("match", 0), ("match", ""),
            ("clock_mhz", "NaN"), ("vram_budget_mib", 0), ("vram_used_mib", -1),
            ("capture_hash", "f" * 64), ("shader_hash", "b" * 63),
            ("shader_hash", "B" * 64), ("shader_hash", "e" * 64),
        ):
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                rows = fixture()
                rows[33][field] = value
                report(rows)
        for index in (1, 32):
            rows = fixture()
            rows[index]["shader_hash"] = "b" * 64
            with self.assertRaises(ValueError):
                report(rows)
        rows = fixture()
        for row in rows:
            row["shader_hash"] = "a" * 64
        with self.assertRaises(ValueError):
            report(rows)

    def test_incomplete_unbalanced_and_duplicate_data(self):
        rows = fixture()
        for malformed in ([], rows[32:], rows[:32], rows[:-1], rows[:-4],
                          rows[:1] + rows, rows[:2] + rows[3:], fixture(aa=3)):
            with self.assertRaises(ValueError):
                report(malformed)
        for text in (HEADER + ",extra\n", HEADER + "\n\n", HEADER + "\naa,0\n"):
            with self.assertRaises(ValueError):
                replay_stats.analyze(io.StringIO(text))

    def test_cli_json_and_input_protection(self):
        with tempfile.TemporaryDirectory() as directory:
            samples = Path(directory) / "samples.csv"
            output = Path(directory) / "report.json"
            manifest = Path(directory) / "run.json"
            run = dict(capture_hash="c"*64, baseline_shader_hash="a"*64,
                       candidate_shader_hash="b"*64, frequency_hz=2_000_000,
                       dispatches_per_phase=32, exact_match_every_sample=True,
                       negative_control_rejected=True)
            manifest.write_text(json.dumps(run), encoding="utf-8")
            samples.write_bytes(stream(fixture()).getvalue().encode("utf-8"))
            original = samples.read_bytes()
            stdout = io.StringIO()
            with redirect_stdout(stdout):
                replay_stats.main([str(samples)])
            replay_stats.main([str(samples), "--output", str(output)])
            self.assertEqual(json.loads(stdout.getvalue()), json.loads(output.read_text()))
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                replay_stats.main([str(samples), "--output", str(samples)])
            self.assertEqual(error.exception.code, 2)
            self.assertEqual(samples.read_bytes(), original)
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                replay_stats.main([str(samples), "--output", str(manifest)])
            with self.assertRaisesRegex(ValueError, "dispatches_per_phase"):
                replay_stats.check_run(report(fixture(ab=6)), run)
            for field in ("negative_control_rejected", "exact_match_every_sample", "capture_hash"):
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, field):
                    replay_stats.check_run(report(fixture()), {**run, field: False})


if __name__ == "__main__":
    unittest.main()
