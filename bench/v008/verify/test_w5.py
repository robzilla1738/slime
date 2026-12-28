import copy
import unittest

import w5


def sample():
    return dict(binary=dict(sha256="a"*64, forbiddenLeaked=[]), split=dict(detected=True),
                caps=dict(capacity_1_429=True, max_connections_128_enforced_and_recovered=True),
                shutdown=dict(submitted=320, ackedBeforeSignal=17, pendingAtSignal=16,
                              signal=dict(delayMs=40, elapsedMs=41, pending=16, connected=30,
                                          acknowledged=17, submitted=33, submissions=[3] + [2]*15,
                                          initial=[dict(id=str(i), startedMs=1, connectedMs=2,
                                                        completedMs=3, status=200) for i in range(1, 17)]),
                              clean_sigterm_exit=0, acked=20, committed=21,
                              receipts=dict(checked=20, committed=21, unacknowledged=1)),
                soak=dict(duration_s=30, warmup_s=5, prewarm_rows=50000, prewarm_attempts=50000, prewarm_ok=50000,
                          unexpected=0, ok=50239, overload_or_abort=1, db_total=50239,
                          receipts=dict(checked=50239, committed=50239, unacknowledged=0),
                          bursts=dict(waves=1, cycles=10, partialWrites=16, attempted=80, connected=80, maxConnectMs=3),
                          burst_waves=[dict(firstId=50161, fresh=80, lastConnectMs=3)],
                          rss_after_prewarm_bytes=98304, rss_final_bytes=106496, rss_growth_pct=9,
                          rss_win1_median_bytes=102400, rss_win2_median_bytes=111616,
                          rss_warm_kib=[99], rss_win1_kib=[100], rss_win2_kib=[109],
                          fd_samples=[dict(ms=1100, fds=18, ok=50001), dict(ms=5050, fds=18, ok=50010), dict(ms=20100, fds=18, ok=50100),
                                      dict(ms=35100, fds=9, ok=50239)],
                          fd_max=18, fd_post_warmup=18, fd_final=9, fd_leak_delta=-9))


class LoadEvidence(unittest.TestCase):
    def test_write_controls(self):
        tap = """ok 1 - W5 rolls back ignored INSERT ON orders WHEN NEW.id = '3' and retries exactly once
ok 2 - W5 rolls back ignored UPDATE ON ledger and retries exactly once
ok 3 - W5 rolls back ignored INSERT ON requests and retries exactly once
ok 4 - W5 refuses to start without a ledger row and can recover
1..4
# tests 4
# pass 4
# fail 0
# cancelled 0
# skipped 0
# todo 0
"""
        w5.writes(tap)
        for bad in (tap.replace("ok 1", "not ok 1"), tap.replace("ledger", "other"),
                    tap.replace("# skipped 0", "# skipped 1"), tap.replace("ok 4", "ok 3")):
            with self.assertRaises(ValueError):
                w5.writes(bad)

    def test_fast_shutdown(self):
        report = sample()
        report["shutdown"]["signal"].update(connected=327, submitted=336, acknowledged=320,
                                              submissions=[19, 23] + [21]*14)
        report["shutdown"].update(submitted=337, ackedBeforeSignal=320, acked=321, committed=322,
                                  receipts=dict(checked=321, committed=322, unacknowledged=1))
        w5.audit(report, "a"*64)
        report["shutdown"]["submitted"] = 335
        with self.assertRaises(ValueError):
            w5.audit(report, "a"*64)

    def test_signal_observations(self):
        for edit in (dict(delayMs=80), dict(connected=16), dict(pending=0), dict(initial=[]),
                     dict(submitted=321), dict(acknowledged=0), dict(elapsedMs=float("nan"))):
            report = sample()
            report["shutdown"]["signal"].update(edit)
            with self.assertRaises(ValueError):
                w5.audit(report, "a"*64)
        report = sample()
        report["shutdown"]["signal"]["initial"][0]["connectedMs"] = 4
        with self.assertRaises(ValueError):
            w5.audit(report, "a"*64)

    def test_misleading_samples(self):
        for change in ("only_final", "stalled", "inflated_prewarm", "rounding"):
            with self.subTest(change=change):
                report = sample()
                run = report["soak"]
                if change == "only_final":
                    run["fd_samples"] = run["fd_samples"][-1:]
                elif change == "stalled":
                    for entry in run["fd_samples"]:
                        entry["ok"] = run["ok"]
                elif change == "inflated_prewarm":
                    run.update(prewarm_attempts=50032, ok=50271, db_total=50271)
                    run["receipts"].update(checked=50271, committed=50271)
                    run["fd_samples"][-1]["ok"] = 50271
                else:
                    run.update(rss_win2_median_bytes=112639, rss_win2_kib=[110])
                with self.assertRaises(ValueError):
                    w5.audit(report, "a"*64)

    def test_raw_observations(self):
        for change in (dict(firstId=50160), dict(fresh=79), dict(lastConnectMs=2),
                       dict(lastConnectMs=-1)):
            report = sample()
            report["soak"]["burst_waves"][0].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                w5.audit(report, "a"*64)
        for change in (dict(connectedMs=42, completedMs=43), dict(completedMs=44)):
            report = sample()
            # All 17 completed responses before the signal were acknowledged.
            # A completed first-wave rejection would contradict that count.
            report["shutdown"]["signal"]["initial"][0].update(status=429)
            with self.assertRaises(ValueError):
                w5.audit(report, "a"*64)
            report["shutdown"]["signal"]["submissions"][:2] = [1, 4]
            report["shutdown"]["signal"]["initial"][0].update(change)
            w5.audit(report, "a"*64)
        report = sample()
        report["soak"]["rss_warm_kib"] = []
        report["soak"]["fd_samples"].pop(0)
        with self.assertRaises(ValueError):
            w5.audit(report, "a"*64)

    def test_impossible_timelines(self):
        for change in ("pending", "elapsed", "connection", "submissions", "duration", "boolean"):
            report = sample()
            drain, run = report["shutdown"], report["soak"]
            signal = drain["signal"]
            if change == "pending":
                drain["pendingAtSignal"] = signal["pending"] = 1
            elif change == "elapsed":
                for client in signal["initial"]:
                    client["completedMs"] = 42
            elif change == "connection":
                signal["connected"] = 17
                signal["submissions"][:2] = [1, 4]
                signal["initial"][0]["completedMs"] = 42
            elif change == "submissions":
                drain["submitted"] += 1
            elif change == "duration":
                run["burst_waves"][0]["lastConnectMs"] = run["bursts"]["maxConnectMs"] = 36000
            else:
                run["bursts"]["waves"] = True
            with self.subTest(change=change), self.assertRaises(ValueError):
                w5.audit(report, "a"*64)

    def test_process_summary(self):
        for key in ("rss_after_prewarm_bytes", "rss_final_bytes", "rss_growth_pct", "fd_max"):
            report = sample()
            del report["soak"][key]
            with self.subTest(key=key), self.assertRaises(ValueError):
                w5.audit(report, "a"*64)
        report = sample()
        # Include exact halfway cases in both directions.
        for difference, expected in ((1, 0.781), (2, 1.563), (-2, -1.563)):
            report["soak"].update(rss_win1_kib=[128], rss_win2_kib=[128+difference],
                                  rss_win1_median_bytes=128*1024,
                                  rss_win2_median_bytes=(128+difference)*1024,
                                  rss_growth_pct=expected)
            w5.audit(report, "a"*64)

    def test_mutations(self):
        report = sample()
        w5.audit(report, "a"*64)
        for field, value in [
            ("binary.sha256", "b"*64), ("split.detected", False),
            ("caps.capacity_1_429", False), ("shutdown.pendingAtSignal", 0),
            ("shutdown.submitted", 319), ("shutdown.pendingAtSignal", 17),
            ("shutdown.receipts.unacknowledged", 0), ("soak.receipts.checked", 50238),
            ("shutdown.receipts.unacknowledged", True), ("shutdown.clean_sigterm_exit", False),
            ("soak.fd_max", 19), ("soak.rss_after_prewarm_bytes", 0),
            ("soak.rss_final_bytes", 1025), ("soak.rss_growth_pct", 8.99),
            ("soak.unexpected", False), ("soak.unexpected", 1), ("soak.bursts.connected", 79),
            ("soak.bursts.partialWrites", 15), ("soak.duration_s", 29),
            ("soak.prewarm_attempts", 50016), ("soak.fd_final", 19),
            ("soak.rss_win1_kib", []), ("soak.rss_win2_median_bytes", 112640),
        ]:
            with self.subTest(field=field):
                variant = copy.deepcopy(report)
                *parents, name = field.split(".")
                section = variant
                for parent in parents:
                    section = section[parent]
                section[name] = value
                with self.assertRaises(ValueError):
                    w5.audit(variant, "a"*64)


if __name__ == "__main__":
    unittest.main()
