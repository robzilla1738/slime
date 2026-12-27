import copy
import unittest

import w5


def sample():
    return dict(binary=dict(sha256="a"*64, forbiddenLeaked=[]), split=dict(detected=True),
                caps=dict(capacity_1_429=True, max_connections_128_enforced_and_recovered=True),
                shutdown=dict(submitted=320, ackedBeforeSignal=17, pendingAtSignal=16,
                              clean_sigterm_exit=0, acked=20, committed=21,
                              receipts=dict(checked=20, committed=21, unacknowledged=1)),
                soak=dict(duration_s=30, warmup_s=5, prewarm_rows=50000, prewarm_attempts=50000,
                          unexpected=0, ok=50239, overload_or_abort=1, db_total=50239,
                          receipts=dict(checked=50239, committed=50239, unacknowledged=0),
                          bursts=dict(waves=1, cycles=10, partialWrites=16, attempted=80, connected=80),
                          rss_win1_median_bytes=102400, rss_win2_median_bytes=111616,
                          rss_win1_kib=[100], rss_win2_kib=[109],
                          fd_samples=[dict(ms=5050, fds=18), dict(ms=35100, fds=9)],
                          fd_post_warmup=18, fd_final=9, fd_leak_delta=-9))


class LoadEvidence(unittest.TestCase):
    def test_mutations(self):
        report = sample()
        w5.audit(report, "a"*64)
        for field, value in [
            ("binary.sha256", "b"*64), ("split.detected", False),
            ("caps.capacity_1_429", False), ("shutdown.pendingAtSignal", 0),
            ("shutdown.receipts.unacknowledged", 0), ("soak.receipts.checked", 50238),
            ("soak.unexpected", 1), ("soak.bursts.connected", 79),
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
