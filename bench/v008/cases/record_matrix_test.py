"""A valid capture can still fail the recording budget."""
from copy import deepcopy
from contextlib import redirect_stderr
import io
import json
import math
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from record_matrix import calibrated, cells, measure_service
from record_perf import WorkerFailure, drive, request_counts, send_request, shop, w5
import record_perf_controls as controls
from record_perf_verify import arm_metrics


class MatrixTests(unittest.TestCase):
    def setUp(self):
        self.audit = dict(service="shop", verified_arms=40, within_budget=True, p99_110=True)
        self.report = dict(service="shop", passed=True, results={str(n): dict(summary=dict(
            record_over_default_rps=dict(low=.90, median=1., high=1.05),
            record_over_default_p99=dict(low=.90, median=.95, high=1.),
            within_10_percent=True, within_10_percent_p99_110=True,
        )) for n in (1, 4, 16, 32)})

    def test_exact_limits(self):
        self.assertTrue(all(row["passed"] for row in cells("shop", self.report, self.audit, 0)))

    def test_measurement_failure_visible_without_private_traceback(self):
        message = b"service=w5 arm=c4-p1-record slot=1 phase=warmup index=1 operation=read error=TimeoutError errno=None"
        for detail, public in [(message + b"\nprivate", message), (b"private", b"")]:
            log = io.BytesIO()
            with patch("record_matrix.subprocess.run") as run, redirect_stderr(io.StringIO()) as errors:
                run.return_value.returncode = 2
                run.return_value.stderr = detail
                self.assertEqual(measure_service([], "w5", log), 2)
            self.assertEqual(errors.getvalue().strip().encode(), public)
            self.assertEqual(log.getvalue(), detail)

    def test_first_failure_survives_peer_barrier_abort(self):
        def submit(_connection, index):
            if index == 1:
                raise TimeoutError("private payload")

        with self.assertRaises(WorkerFailure) as caught:
            drive(8080, submit, clients=2, warmup=2, measured=1)
        self.assertIn("slot=1 phase=warmup index=1", str(caught.exception))
        self.assertIsInstance(caught.exception.__cause__, TimeoutError)
        self.assertNotIn("private payload", str(caught.exception))

    def test_control_timeout_identifies_arm_and_stage_without_retrying(self):
        def fixture(directory, service, binary, record, clients, delay_ns, client="c", **load):
            if directory.name.startswith("pilot-"):
                directory.mkdir()
                data = dict(samples_ns=[100], elapsed_ns=100, rps=1e9/100, shutdown_ns=1, p99_ns=100)
                (directory / "service.db").write_bytes(b"db")
                (directory / "observed.jsonl").write_text('["",200,""]\n' * 12)
                controls.save(directory / "metrics.json", data)
                return data

            def submit(_connection, index):
                if index:
                    return send_request(8080, b"private request")

            return drive(8080, submit, clients, **load)

        with (TemporaryDirectory() as temp, patch("socket.create_connection") as create,
              patch.multiple(controls, SOURCES={"shop": ""}, LADDER=(1,),
                             trial=fixture, request_counts=lambda *_: (1, 1)),
              patch("record_perf_verify.check_receipts")):
            root = Path(temp) / "controls"
            binary = Path(temp) / "default"
            binary.write_bytes(b"default")
            sock = create.return_value.__enter__.return_value
            sock.recv.side_effect = TimeoutError("private reply")
            with self.assertRaises(ValueError) as caught:
                controls.calibrate(root, {"shop": binary}, True)
            self.assertIn("arm=r01-null-shop-c1-p1-default slot=0 phase=measured index=0 "
                          "operation=read error=TimeoutError", str(caught.exception))
            self.assertNotIn("private", str(caught.exception))
            create.assert_called_once()
            self.assertEqual(len((root / "arms.jsonl").read_text().splitlines()), 1)
            self.assertFalse((root / "controls.json").exists())

    def test_seed_failures_distinguish_connect_and_send(self):
        for operation in ("connect", "send"):
            with self.subTest(operation), patch("socket.create_connection") as create:
                sock = create.return_value.__enter__.return_value
                failing = create if operation == "connect" else sock.sendall
                failing.side_effect = TimeoutError()
                with self.assertRaisesRegex(WorkerFailure, f"phase=seed index=0 operation={operation}"):
                    shop(8080)
                failing.assert_called_once()

    def test_w5_failure_identifies_request_or_read(self):
        for call, operation in [("request", "request"), ("getresponse", "read")]:
            with self.subTest(call), patch("record_perf.HTTPConnection") as connection:
                failed = getattr(connection.return_value, call)
                failed.side_effect = ConnectionResetError(104, "private")
                with self.assertRaisesRegex(WorkerFailure,
                                            f"operation={operation} error=ConnectionResetError errno=104"):
                    drive(8080, w5, clients=1, warmup=0, measured=1)
                failed.assert_called_once()

    def test_verified_miss(self):
        for key, bound, value in [("record_over_default_rps", "low", math.nextafter(.90, 0.)),
                                  ("record_over_default_p99", "high", math.nextafter(1., 2.))]:
            report = deepcopy(self.report)
            last = report["results"]["32"]["summary"]
            last[key][bound] = value
            with self.assertRaises(ValueError):
                cells("shop", report, self.audit, 0)
            report["passed"] = last["within_10_percent"] = False
            last["within_10_percent_p99_110"] = bound == "high"
            audit = dict(self.audit, within_budget=False, p99_110=bound == "high")
            with self.assertRaises(ValueError):
                cells("shop", report, audit, 0)
            result = cells("shop", report, audit, 1)
            self.assertEqual([row["passed"] for row in result], [True, True, True, False])
            self.assertEqual(result[-1]["p99_110"], bound == "high")

    def test_invalid_evidence(self):
        for audit in (dict(self.audit, service="w5"), dict(self.audit, verified_arms=39),
                      dict(self.audit, within_budget=False)):
            with self.assertRaises(ValueError):
                cells("shop", self.report, audit, 0)
        del self.report["results"]["16"]
        with self.assertRaises(ValueError):
            cells("shop", self.report, self.audit, 0)


class CalibrationTests(unittest.TestCase):
    def test_full_protocol(self):
        self.assertEqual(request_counts("w5"), (128, 1000))
        self.assertEqual(request_counts("w5", clients=4), (128, 1500))
        self.assertEqual(request_counts("w5", clients=16), (128, 2000))
        self.assertEqual(request_counts("w5", clients=32), (128, 2000))
        self.assertEqual(request_counts("shop"), (100, 1000))
        self.assertEqual(request_counts("shop", clients=1), (100, 2000))
        self.assertEqual(request_counts("shop", clients=4), (100, 1000))
        self.assertEqual(request_counts("shop", clients=16), (100, 1000))
        self.assertEqual(request_counts("shop", clients=32), (100, 2000))
        self.assertEqual(request_counts("w5", smoke=True), (32, 100))
        self.assertEqual(controls.pilot_delay([99, 103]), 21)
        self.assertEqual(controls.PAIRS, 30)

    def test_schedule_interleaves_services_at_each_client_count(self):
        first_eight = [(s, c) for _, _, s, c, _ in list(controls.schedule())[:8]]
        self.assertEqual(first_eight, [
            ("w5", 1), ("shop", 1), ("w5", 4), ("shop", 4),
            ("w5", 16), ("shop", 16), ("w5", 32), ("shop", 32),
        ])

    def test_timewait_drain_guard(self):
        slept = []
        # Non-shop services skip polling completely.
        controls._wait_timewait_drain("w5", read_tw=lambda: self.fail("should not read"), sleep=slept.append)
        # Below 0.65 threshold returns without sleeping.
        controls._wait_timewait_drain("shop", read_tw=lambda: (40000, 65536), sleep=slept.append)
        self.assertEqual(slept, [])
        # At >= 0.65 threshold, sleeps 0.5s increments until tw < 0.50 * max_tw.
        readings = iter([(50000, 65536), (35000, 65536), (32000, 65536)])
        clock = iter([0.0, 0.0, 0.5, 1.0])
        with redirect_stderr(io.StringIO()) as err:
            controls._wait_timewait_drain(
                "shop", read_tw=lambda: next(readings), sleep=slept.append, monotonic=lambda: next(clock),
            )
        self.assertEqual(slept, [0.5, 0.5])
        self.assertIn("tw_drain service=shop tw=32000/65536", err.getvalue())
        # Respects the 70s cap when tw never drains.
        slept.clear()
        now = [0.0]
        def advance(dt):
            slept.append(dt)
            now[0] += dt
        with redirect_stderr(io.StringIO()):
            controls._wait_timewait_drain(
                "shop", read_tw=lambda: (60000, 65536), sleep=advance, monotonic=lambda: now[0],
            )
        self.assertAlmostEqual(sum(slept), 70.0)

    def test_control_thresholds_count_complete_matrices(self):
        rows = [dict(run=run, control=control, service=s, clients=c, passed=control == "null")
                for run, control, s, c, _ in controls.schedule()]
        self.assertEqual(len(rows), 20 * 2 * 8)
        first = next(r for r in rows if r["run"] == 1 and r["control"] == "null")
        second = next(r for r in rows if r["run"] == 2 and r["control"] == "null")
        first["passed"] = False
        self.assertEqual(controls.score(rows, "passed"),
                         dict(null_passes=19, slowdown_failures=20, passed=True))
        second["passed"] = False
        self.assertFalse(controls.score(rows, "passed")["passed"])
        second["passed"] = True
        for row in rows:
            if row["run"] == 3 and row["control"] == "delay":
                row["passed"] = True
        self.assertFalse(controls.score(rows, "passed")["passed"])
        for incomplete in [rows[:-1], rows[:-1] + [rows[0]]]:
            with self.assertRaisesRegex(ValueError, "incomplete calibration"):
                controls.score(incomplete, "passed")

    def test_sensitivity_is_separate(self):
        def result(rps, p99):
            row = dict(default=dict(rps=100, p99_ns=100), record=dict(rps=rps, p99_ns=p99))
            return controls.verdict([row] * 5)
        self.assertTrue(result(100, 100)["p99_100"])
        self.assertFalse(result(90, 110)["p99_100"])
        self.assertTrue(result(90, 110)["p99_110"])
        self.assertFalse(result(89, 110)["p99_110"])
        self.assertFalse(result(100, 120)["p99_110"])

    def test_calibration_required_to_apply_margin(self):
        hashes = {"w5": "w5-hash", "shop": "shop-hash"}
        matrix = dict(rows=[dict(passed=False, p99_100=False, p99_110=True)] * 8,
                      audits={s: dict(binary_sha256=dict(default=h)) for s, h in hashes.items()})
        score = dict(null_passes=19, slowdown_failures=20, passed=True)
        summary = dict(verified_arms=3208, p99_110=score, inputs=dict(binary_sha256=hashes))
        result = calibrated(matrix, summary)
        self.assertTrue(result["passed"])
        self.assertEqual(result["p99_limit"], 1.10)
        self.assertTrue(all(row["passed"] and not row["p99_100"] for row in result["rows"]))
        summary15 = dict(verified_arms=9608, p99_110=score, inputs=dict(binary_sha256=hashes, pairs=15))
        self.assertTrue(calibrated(matrix, summary15)["passed"])
        with self.assertRaisesRegex(ValueError, "incomplete control evidence"):
            calibrated(matrix, dict(summary15, verified_arms=9607))
        for bad in [dict(null_passes=18), dict(slowdown_failures=19)]:
            summary["p99_110"] = score | bad
            with self.assertRaisesRegex(ValueError, "calibration verdict"):
                calibrated(matrix, summary)
            summary["p99_110"]["passed"] = False
            result = calibrated(matrix, summary)
            self.assertEqual(result["p99_limit"], 1.00)
            self.assertFalse(result["passed"])
            # A failed null or sensitivity control invalidates the release
            # decision even if the recorded workload passes both limits.
            strict = dict(matrix, rows=[dict(row, p99_100=True) for row in matrix["rows"]])
            result = calibrated(strict, summary)
            self.assertTrue(all(row["passed"] for row in result["rows"]))
            self.assertFalse(result["passed"])
        with self.assertRaisesRegex(ValueError, "incomplete control evidence"):
            calibrated(matrix, dict(summary, verified_arms=3207))
        with self.assertRaisesRegex(ValueError, "calibration binaries"):
            calibrated(matrix, dict(summary, inputs=dict(binary_sha256=hashes | {"w5": "other"})))
        bound_matrix = dict(
            rows=matrix["rows"],
            audits={s: dict(binary_sha256=dict(default=h), pairs=15, warmup=32 if s == "w5" else 100,
                            measured=1000, client="c")
                    for s, h in hashes.items()},
        )
        loads = dict(w5=dict(warmup=32, measured=1000), shop=dict(warmup=100, measured=1000))
        good_ctrl = dict(verified_arms=9608, p99_110=score | dict(passed=True),
                         inputs=dict(binary_sha256=hashes, pairs=15, loads=loads, client="c"))
        self.assertTrue(calibrated(bound_matrix, good_ctrl)["passed"])
        for bad_inputs, bad_arms, pattern in [
            (dict(pairs=5), 3208, "calibration pairs"),
            (dict(client="python"), 9608, "calibration client"),
            (dict(loads=loads | dict(shop=dict(warmup=100, measured=3000))), 9608, "calibration loads"),
        ]:
            bad_ctrl = dict(good_ctrl, verified_arms=bad_arms, inputs=good_ctrl["inputs"] | bad_inputs)
            with self.assertRaisesRegex(ValueError, pattern):
                calibrated(bound_matrix, bad_ctrl)
        per_c = {s: {str(c): dict(warmup=128 if s == "w5" else 100, measured=2000 if (s == "w5" and c >= 16) else 1000)
                     for c in (1, 4, 16, 32)} for s in hashes}
        bound_matrix["audits"]["w5"] |= dict(warmup=128, loads=per_c["w5"])
        bound_matrix["audits"]["shop"] |= dict(loads=per_c["shop"])
        good_per_c = dict(good_ctrl, inputs=good_ctrl["inputs"] | dict(
            loads=dict(w5=dict(warmup=128, measured=1000), shop=dict(warmup=100, measured=1000)),
            loads_by_clients=per_c,
        ))
        self.assertTrue(calibrated(bound_matrix, good_per_c)["passed"])
        bad_per_c = dict(good_per_c, inputs=good_per_c["inputs"] | dict(
            loads_by_clients=per_c | dict(w5=per_c["w5"] | {"32": dict(warmup=128, measured=1000)})
        ))
        with self.assertRaisesRegex(ValueError, "per-concurrency loads"):
            calibrated(bound_matrix, bad_per_c)
        # Current n=30 protocol (19,208 control arms) with tuned per-concurrency loads.
        per_c30 = {
            "w5": {str(c): dict(warmup=128, measured=2000 if c >= 16 else (1500 if c == 4 else 1000)) for c in (1, 4, 16, 32)},
            "shop": {str(c): dict(warmup=100, measured=2000 if c in (1, 32) else 1000) for c in (1, 4, 16, 32)},
        }
        matrix30 = dict(
            rows=matrix["rows"],
            audits={s: dict(binary_sha256=dict(default=h), pairs=30, warmup=128 if s == "w5" else 100,
                            measured=1000, client="c", loads=per_c30[s])
                    for s, h in hashes.items()},
        )
        summary30 = dict(
            verified_arms=19208, p99_110=score | dict(passed=True),
            inputs=dict(binary_sha256=hashes, pairs=30, client="c",
                        loads=dict(w5=dict(warmup=128, measured=1000), shop=dict(warmup=100, measured=1000)),
                        loads_by_clients=per_c30),
        )
        self.assertTrue(calibrated(matrix30, summary30)["passed"])
        with self.assertRaisesRegex(ValueError, "incomplete control evidence"):
            calibrated(matrix30, dict(summary30, verified_arms=19207))

    def test_injected_time_excludes_warmup_and_is_verified(self):
        def submit(_, index):
            return index
        # Sub-millisecond delay uses the precise spin tail without sleeping.
        with patch("record_perf.perf_counter_ns",
                   side_effect=[1, 2, 3, 3, 103, 104, 105, 106, 106, 206, 211, 212]), patch("record_perf.sleep") as sleep:
            observed, data = drive(0, submit, clients=1, warmup=2, measured=2, delay_ns=100)
        self.assertEqual(observed, [0, 1, 2, 3])
        self.assertEqual(data["samples_ns"], [102, 106])
        self.assertEqual(data["delays_ns"], [101, 105])
        sleep.assert_not_called()
        # Delays above the spin threshold sleep down to the 150 us tail first.
        with patch("record_perf.perf_counter_ns",
                   side_effect=[1, 2, 3, 3, 500_003, 500_004, 500_005]), patch("record_perf.sleep") as sleep:
            _, long_data = drive(0, submit, clients=1, warmup=0, measured=1, delay_ns=500_000)
        sleep.assert_called_once()
        self.assertAlmostEqual(sleep.call_args.args[0], 350_000 / 1e9)
        self.assertEqual(long_data["delays_ns"], [500_001])
        with TemporaryDirectory() as temp, patch("record_perf_verify.check_receipts"):
            directory = Path(temp)
            plan = dict(service="w5", warmup=2, measured=2)
            (directory / "observed.jsonl").write_text('["",200,""]\n' * 4)
            path = directory / "metrics.json"
            data["shutdown_ns"] = 10
            path.write_text(json.dumps(data))
            arm_metrics(directory, plan, 1, False, delay_ns=100)
            with self.assertRaises(ValueError):
                arm_metrics(directory, plan, 1, False)
            for invalid in [[99, 105], [100, 106], [100], [True, 105]]:
                path.write_text(json.dumps(data | dict(delays_ns=invalid)))
                with self.assertRaisesRegex(ValueError, "injected delay"):
                    arm_metrics(directory, plan, 1, False, delay_ns=100)

    def test_calibration_binds_pilots_logs_samples_and_default_binary(self):
        # Miniature timing fixtures exercise the complete evidence layout and pruning.
        index = 0

        def fixture(directory, service, binary, record, clients, delay_ns, **load):
            nonlocal index
            index += 1
            directory.mkdir()
            self.assertFalse(record)
            elapsed = 100 + index + delay_ns
            data = dict(samples_ns=[elapsed], elapsed_ns=elapsed, rps=1e9/elapsed,
                        shutdown_ns=1, p99_ns=elapsed)
            if delay_ns:
                data["delays_ns"] = [delay_ns]
            (directory / "service.db").write_bytes(b"db")
            (directory / "service.db-wal").write_bytes(b"wal")
            (directory / "service.db-shm").write_bytes(b"shm")
            (directory / "service.stderr").write_text("ok\n")
            (directory / "observed.jsonl").write_text('["",200,""]\n')
            controls.save(directory / "metrics.json", data)
            return data

        with (TemporaryDirectory() as temp, redirect_stderr(io.StringIO()),
              patch.multiple(controls, SOURCES={"w5": ""}, LADDER=(1,), PAIRS=1, RUNS=1,
                             trial=fixture, request_counts=lambda *_: (0, 1)),
              patch("record_perf_verify.check_receipts")):
            root = Path(temp) / "controls"
            binary = Path(temp) / "default"
            binary.write_bytes(b"default")
            binaries = {"w5": binary}
            summary = controls.calibrate(root, binaries, True)
            self.assertEqual(summary["verified_arms"], 5)
            # Passing control arms prune bulky DB/observed files while keeping metrics and stderr.
            arm_dir = root / "r01-null-w5-c1-p1-default"
            for name in controls.EPHEMERAL_ARTIFACTS:
                self.assertFalse((arm_dir / name).exists())
            self.assertTrue((arm_dir / "metrics.json").is_file())
            self.assertTrue((arm_dir / "service.stderr").is_file())
            self.assertEqual(summary, controls.calibrate(root, binaries, False))
            # Half-pruned arm (e.g. stray WAL or observed.jsonl) fails verification.
            (arm_dir / "service.db-wal").write_bytes(b"wal")
            with self.assertRaises(ValueError):
                controls.calibrate(root, binaries, False)
            (arm_dir / "service.db-wal").unlink()
            # Tampering with metrics.json, arms.jsonl, delays, controls or binary fails verification.
            bad_arms_line = json.loads((root / "arms.jsonl").read_text().splitlines()[0])
            bad_arms_line["verified_receipts"] = 99
            bad_arms = (json.dumps(bad_arms_line) + "\n"
                        + "\n".join((root / "arms.jsonl").read_text().splitlines()[1:]) + "\n").encode()
            for path, replacement in [
                (root / "delays_ns.json", b'{"w5-c1": 1}'),
                (root / "arms.jsonl", b"{}\n"),
                (root / "arms.jsonl", bad_arms),
                (root / "controls.json", b"{}"),
                (arm_dir / "metrics.json", (root / "pilot-w5-c1/metrics.json").read_bytes()),
                (binary, b"changed"),
                (binary, b"SLIME_RECORD_OUT"),
            ]:
                original = path.read_bytes()
                path.write_bytes(replacement)
                with self.assertRaises(ValueError):
                    controls.calibrate(root, binaries, False)
                path.write_bytes(original)

            # Failed control verification retains full service.db and observed.jsonl untouched.
            fail_root = Path(temp) / "controls-fail"
            with patch("record_perf_verify.check_receipts", side_effect=ValueError("bad db")):
                with self.assertRaisesRegex(ValueError, "bad db"):
                    controls.calibrate(fail_root, binaries, True)
            self.assertTrue((fail_root / "pilot-w5-c1" / "service.db").is_file())
            self.assertTrue((fail_root / "pilot-w5-c1" / "observed.jsonl").is_file())

            # Legacy unpruned control layout (no artifacts/verified_receipts in arms.jsonl) still verifies.
            legacy_root = Path(temp) / "controls-legacy"
            controls.campaign(legacy_root, binaries, True)
            legacy_entries = []
            for line in (legacy_root / "arms.jsonl").read_text().splitlines():
                entry = json.loads(line)
                entry.pop("artifacts")
                entry.pop("verified_receipts")
                legacy_entries.append(json.dumps(entry))
                d = legacy_root / entry["arm"]
                (d / "service.db").write_bytes(b"db")
                (d / "observed.jsonl").write_text('["",200,""]\n')
            (legacy_root / "arms.jsonl").write_text("\n".join(legacy_entries) + "\n")
            legacy_summary = controls.campaign(legacy_root, binaries, False)
            self.assertEqual(legacy_summary["verified_arms"], 5)
            (legacy_root / "pilot-w5-c1" / "service.db").unlink()
            with self.assertRaises(ValueError):
                controls.campaign(legacy_root, binaries, False)


class StatsTests(unittest.TestCase):
    def test_t_critical_and_wilcoxon_indices(self):
        from record_perf_stats import t_critical_95_1s, wilcoxon_lower_index
        self.assertAlmostEqual(t_critical_95_1s(14), 1.7613101358, places=8)
        self.assertAlmostEqual(t_critical_95_1s(29), 1.6991270265, places=8)
        self.assertAlmostEqual(t_critical_95_1s(30), 1.6972608866, places=8)
        self.assertAlmostEqual(t_critical_95_1s(100), 1.6602343261, places=6)
        self.assertEqual(wilcoxon_lower_index(5), 0)
        self.assertEqual(wilcoxon_lower_index(15), 30)
        self.assertEqual(wilcoxon_lower_index(20), 60)
        idx30 = wilcoxon_lower_index(30)
        self.assertEqual(idx30, 151)
        # Verify exact Wilcoxon signed-rank tail probability at n=30: P(W+ <= 151) <= 0.05 < P(W+ <= 152).
        max_s = 30 * 31 // 2
        dp = [0] * (max_s + 1)
        dp[0] = 1
        for k in range(1, 31):
            for s in range(max_s, k - 1, -1):
                dp[s] += dp[s - k]
        total = 1 << 30
        self.assertLessEqual(sum(dp[: idx30 + 1]) / total, 0.05)
        self.assertGreater(sum(dp[: idx30 + 2]) / total, 0.05)

    def test_n15_preserves_legacy_n5_and_resists_single_outlier(self):
        from record_perf_stats import paired_summary
        # 14 clean pairs at ~1.00 + 1 outlier spike at 1.95x p99.
        rows = [dict(default=dict(rps=100.0, p99_ns=100), record=dict(rps=100.0, p99_ns=100)) for _ in range(14)]
        rows.insert(2, dict(default=dict(rps=100.0, p99_ns=100), record=dict(rps=100.0, p99_ns=195)))
        summary = paired_summary(rows)
        self.assertEqual(summary["method"], "hodges_lehmann_1s95")
        self.assertEqual(summary["pairs"], 15)
        self.assertTrue(summary["within_10_percent_p99_110"])
        self.assertFalse(summary["paired_t"]["within_10_percent_p99_110"])
        self.assertFalse(summary["legacy_n5"]["within_10_percent_p99_110"])
        self.assertEqual(summary["legacy_n5"], paired_summary(rows[:5]))


class ShardingAndSummaryTests(unittest.TestCase):
    def test_shard_rounds_partitions_40_whole_rounds_across_8_shards(self):
        seen = []
        for s in range(8):
            rounds = controls.shard_rounds(s, 8)
            self.assertEqual(len(rounds), 5)
            nulls = sum(1 for _, c in rounds if c == "null")
            delays = sum(1 for _, c in rounds if c == "delay")
            self.assertIn((nulls, delays), {(3, 2), (2, 3)})
            # Controls alternate inside each shard so neither always goes first or last.
            for (_, c1), (_, c2) in zip(rounds, rounds[1:]):
                self.assertNotEqual(c1, c2)
            seen.extend(rounds)
        expected = [(r, c) for r in range(1, 21) for c in ("null", "delay")]
        self.assertEqual(len(seen), 40)
        self.assertEqual(set(seen), set(expected))
        with self.assertRaises(ValueError):
            controls.shard_rounds(8, 8)
        with self.assertRaises(ValueError):
            controls.shard_rounds(-1, 8)

    def test_cpu_identity_mismatch_rejected(self):
        hashes = {"w5": "w5-hash", "shop": "shop-hash"}
        cpu_a = dict(vendor_id="AuthenticAMD", model_name="AMD EPYC 7763", cpu_family="25", model="1", stepping="1", logical_cpus=4)
        cpu_b = dict(cpu_a, model_name="Intel Xeon 8370C")
        matrix = dict(
            inputs=dict(cpu=cpu_a),
            rows=[dict(passed=True, p99_100=True, p99_110=True)] * 8,
            audits={s: dict(binary_sha256=dict(default=h)) for s, h in hashes.items()},
        )
        score = dict(null_passes=20, slowdown_failures=20, passed=True)
        good = dict(verified_arms=3208, p99_110=score, inputs=dict(binary_sha256=hashes, cpu=cpu_a))
        self.assertTrue(calibrated(matrix, good)["passed"])
        with self.assertRaisesRegex(ValueError, "cpu"):
            calibrated(matrix, dict(good, inputs=dict(binary_sha256=hashes, cpu=cpu_b)))
        with self.assertRaisesRegex(ValueError, "cpu"):
            calibrated(matrix, dict(good, inputs=dict(binary_sha256=hashes)))

    def test_sharded_campaign_merges_to_verifiable_controls(self):
        index = 0

        def fixture(directory, service, binary, record, clients, delay_ns, **load):
            nonlocal index
            index += 1
            directory.mkdir()
            elapsed = 100 + index + delay_ns
            data = dict(samples_ns=[elapsed], elapsed_ns=elapsed, rps=1e9 / elapsed,
                        shutdown_ns=1, p99_ns=elapsed)
            if delay_ns:
                data["delays_ns"] = [delay_ns]
            (directory / "service.db").write_bytes(b"db")
            (directory / "observed.jsonl").write_text('["",200,""]\n')
            (directory / "service.stderr").write_text("ok\n")
            controls.save(directory / "metrics.json", data)
            return data

        cpu_a = dict(vendor_id="AuthenticAMD", model_name="EPYC-Test", cpu_family="25", model="1", stepping="0", logical_cpus=8)
        cpu_b = dict(cpu_a, model_name="Xeon-Other")
        with (TemporaryDirectory() as temp, redirect_stderr(io.StringIO()),
              patch.multiple(controls, SOURCES={"w5": ""}, LADDER=(1,), PAIRS=1, RUNS=4,
                             trial=fixture, request_counts=lambda *_: (0, 1)),
              patch("record_perf_controls.cpu_identity", return_value=cpu_a),
              patch("record_perf_verify.check_receipts")):
            t = Path(temp)
            binary = t / "default"
            binary.write_bytes(b"default")
            binaries = {"w5": binary}
            pilots = t / "pilots"
            controls.run_pilots(pilots, binaries)
            shard_dirs = []
            for s in range(4):
                sd = t / f"shard-{s}"
                controls.run_shard(sd, binaries, pilots, s, 4, expected_inputs=pilots / "inputs.json")
                shard_dirs.append(sd)
            merged = t / "controls"
            summary = controls.merge_shards(merged, binaries, pilots, shard_dirs, expected_cpu=cpu_a)
            self.assertEqual(summary["verified_arms"], 1 + 4 * 2 * 1 * 2)
            # Offline full verification works on the canonical merged directory.
            self.assertEqual(summary, controls.calibrate(merged, binaries, False))
            # Reject mismatched CPU in expected_cpu or in a shard.
            with self.assertRaisesRegex(ValueError, "CPU"):
                controls.merge_shards(t / "bad-cpu-exp", binaries, pilots, shard_dirs, expected_cpu=cpu_b)
            bad_shard = t / "shard-bad"
            bad_inputs = controls.read(shard_dirs[0] / "inputs.json")
            bad_inputs["cpu"] = cpu_b
            bad_shard.mkdir()
            controls.save(bad_shard / "inputs.json", bad_inputs)
            controls.save(bad_shard / "meta.json", controls.read(shard_dirs[0] / "meta.json"))
            with self.assertRaisesRegex(ValueError, "CPU"):
                controls.merge_shards(t / "bad-cpu-shard", binaries, pilots, [bad_shard, *shard_dirs[1:]])
            # Pre-flight CPU check fails fast before running arms.
            with patch("record_perf_controls.cpu_identity", return_value=cpu_b):
                with self.assertRaisesRegex(ValueError, "CPU"):
                    controls.run_shard(t / "shard-failfast", binaries, pilots, 0, 4, expected_inputs=pilots / "inputs.json")
                self.assertFalse((t / "shard-failfast").exists())

    def test_format_summary_surfaces_misses_prominently(self):
        from record_matrix import format_summary
        rows = []
        for s in ("w5", "shop"):
            for c in (1, 4, 16, 32):
                p100 = not (s == "w5" and c == 16)
                p110 = not (s == "shop" and c == 32)
                rps_low = 0.88 if (s == "w5" and c == 32) else 0.94
                p99_high = 1.05 if (s == "w5" and c == 16) else (1.14 if (s == "shop" and c == 32) else 0.99)
                rows.append(dict(
                    service=s, clients=c,
                    throughput=dict(low=rps_low, median=rps_low + 0.02, high=1.01),
                    p99=dict(low=0.95, median=1.0, high=p99_high),
                    p99_100=p100 and rps_low >= 0.90,
                    p99_110=p110 and rps_low >= 0.90,
                    passed=p110 and rps_low >= 0.90,
                ))
        report = dict(
            inputs=dict(cpu=dict(model_name="AMD EPYC", logical_cpus=8)),
            rows=rows, p99_limit=1.10, passed=False,
            controls=dict(p99_110=dict(null_passes=20, slowdown_failures=20, passed=True)),
        )
        text, annotations = format_summary(report)
        self.assertIn("FAIL", text)
        self.assertIn("w5 c=16", text)
        self.assertIn("w5 c=32", text)
        self.assertIn("shop c=32", text)
        self.assertIn("0% goal", text)
        self.assertIn("<=10% gate", text)
        self.assertIn("throughput", text.lower())
        self.assertTrue(any(a.startswith("::warning::") and "w5 c=16" in a for a in annotations))
        self.assertTrue(any(a.startswith("::error::") and "w5 c=32" in a for a in annotations))
        self.assertTrue(any(a.startswith("::error::") and "shop c=32" in a for a in annotations))

    def test_runner_probe_only_reallocates_a_different_cpu(self):
        intel = dict(logical_cpus=4, vendor_id="GenuineIntel", cpu_family="6", model="173",
                     model_name="Intel(R) Xeon(R) 6975P-C", stepping="1")
        amd = dict(logical_cpus=4, vendor_id="AuthenticAMD", cpu_family="26", model="2",
                   model_name="AMD EPYC 9V45 96-Core Processor", stepping="1")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            pilots = root / "controls-pilots"
            pilots.mkdir()
            matrix = root / "inputs.json"
            pilot = pilots / "inputs.json"
            matrix.write_text(json.dumps({"cpu": intel}))
            pilot.write_text(matrix.read_text())
            with patch.object(controls, "cpu_identity", return_value=intel):
                self.assertTrue(controls.runner_matches(root))
            with patch.object(controls, "cpu_identity", return_value=amd), redirect_stderr(io.StringIO()):
                self.assertFalse(controls.runner_matches(root))
            with patch.object(controls, "cpu_identity", return_value={"logical_cpus": 4}):
                with self.assertRaisesRegex(ValueError, "missing CPU"):
                    controls.runner_matches(root)
            for field, value in (("model", "-1"), ("cpu_family", "unknown"), ("stepping", "１")):
                malformed = {**intel, field: value}
                with patch.object(controls, "cpu_identity", return_value=malformed):
                    with self.assertRaisesRegex(ValueError, f"invalid CPU {field}"):
                        controls.runner_matches(root)
            pilot.write_text(json.dumps({"cpu": amd}))
            with self.assertRaisesRegex(ValueError, "matrix vs pilots"):
                controls.runner_matches(root)
            matrix.write_text(json.dumps({"cpu": {}}))
            pilot.write_text(matrix.read_text())
            with self.assertRaisesRegex(ValueError, "logical CPU count"):
                controls.runner_matches(root)

    def test_qualify_workflow_splits_controls_into_8_shards(self):
        wf = Path(__file__).resolve().parents[3] / ".github/workflows/qualify-linux.yml"
        text = wf.read_text()
        self.assertIn("shard: [0, 1, 2, 3, 4, 5, 6, 7]", text)
        self.assertIn("uses: ./.github/workflows/linux-control-shard.yml", text)
        worker = wf.with_name("linux-control-shard.yml").read_text()
        self.assertIn("--shards 8", worker)
        self.assertIn("--expected-inputs target/recording-inputs/inputs.json", worker)
        self.assertIn("if: steps.cpu.outputs.state == 'matched'", worker)
        self.assertIn('FINAL_ALLOCATION: "true"', worker)
        self.assertEqual(worker.count("steps: *measure"), 11)
        for n in range(1, 12):
            self.assertIn(f"needs: runner{n}\n    if: needs.runner{n}.outputs.state == 'different'", worker)
        self.assertIn("--shards 8", text)
        self.assertIn("record_matrix.py summary", text)
        self.assertIn("GITHUB_STEP_SUMMARY", text)
        self.assertIn("record_perf_controls.py merge", text)
        self.assertIn("--expected-inputs", text)
        self.assertNotIn("timeout-minutes: 330", text)


if __name__ == "__main__":
    unittest.main()
