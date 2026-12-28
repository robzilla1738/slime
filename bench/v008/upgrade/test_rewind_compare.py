"""Unit tests for the pinned 0.0.7 -> 0.0.8 shop-v007.slimerun rewind comparison."""
from copy import deepcopy
import json
import struct
import sys
from pathlib import Path
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify import assert_shop_v007_rewind_match, assert_w5_v008_reverse_rewind_match, tape_has_deltas


def sample_reports():
    prev = dict(
        verdict="ok",
        request_id="A_retry",
        actual=dict(outcome="rolled_back"),
        db_state=dict(
            balance=[dict(pk="1", version=4, cols=dict(ledger=7500))],
            receipts=[
                dict(pk="1", version=2, cols=dict(amount=4500)),
                dict(pk="2", version=1, cols=dict(amount=3000)),
            ],
        ),
    )
    curr = deepcopy(prev)
    curr["db_state"]["balance"][0]["version"] = 1
    curr["db_state"]["receipts"][0]["version"] = 1
    return prev, curr


class RewindCompareTests(unittest.TestCase):
    def test_accepts_only_exact_documented_version_fix(self):
        prev, curr = sample_reports()
        assert_shop_v007_rewind_match(prev, curr)
        self.assertEqual(prev["db_state"]["balance"][0]["version"], 4)
        self.assertEqual(curr["db_state"]["balance"][0]["version"], 1)

    def test_rejects_any_other_version_col_row_or_field_change(self):
        prev, curr = sample_reports()
        cases = [
            lambda p, c: p["db_state"]["balance"][0].update(version=3),
            lambda p, c: c["db_state"]["balance"][0].update(version=2),
            lambda p, c: p["db_state"]["receipts"][0].update(version=3),
            lambda p, c: c["db_state"]["receipts"][0].update(version=2),
            lambda p, c: c["db_state"]["receipts"][1].update(version=2),
            lambda p, c: c["db_state"]["balance"][0]["cols"].update(ledger=7501),
            lambda p, c: c["db_state"]["receipts"].append(dict(pk="3", version=1, cols=dict(amount=100))),
            lambda p, c: c["actual"].update(outcome="committed"),
            lambda p, c: c["db_state"]["balance"].append(dict(pk="1", version=1, cols=dict(ledger=7500))),
        ]
        for idx, mutate in enumerate(cases):
            p, c = deepcopy(prev), deepcopy(curr)
            mutate(p, c)
            with self.subTest(case=idx), self.assertRaises(AssertionError):
                assert_shop_v007_rewind_match(p, c)


class W5ReverseRewindCompareTests(unittest.TestCase):
    def sample_reports(self):
        curr = dict(
            verdict="ok",
            request_id="A_retry",
            confidence_scope=dict(compiler_version="0.0.8", live_io=False),
            actual=dict(outcome="rolled_back"),
            db_state=dict(
                ledger=[dict(pk="1", version=1, cols=dict(total=18))],
                orders=[
                    dict(pk="7", version=1, cols=dict(cents=8)),
                    dict(pk="11", version=1, cols=dict(cents=12)),
                ],
                requests=[
                    dict(pk="A", version=1, cols=dict()),
                    dict(pk="B", version=1, cols=dict()),
                ],
            ),
        )
        prev = deepcopy(curr)
        prev["db_state"] = {}
        return prev, curr

    def test_accepts_only_empty_v007_db_state_with_exact_other_fields(self):
        prev, curr = self.sample_reports()
        assert_w5_v008_reverse_rewind_match(prev, curr, has_deltas=True)
        self.assertEqual(prev["db_state"], {})
        self.assertEqual(curr["db_state"]["ledger"][0]["cols"]["total"], 18)
        with self.assertRaises(AssertionError):
            assert_w5_v008_reverse_rewind_match(prev, curr, has_deltas=False)
        assert_w5_v008_reverse_rewind_match(deepcopy(curr), curr, has_deltas=False)

    def test_rejects_any_other_difference(self):
        prev, curr = self.sample_reports()
        cases = [
            lambda p, c: p.update(db_state=dict(ledger=[])),
            lambda p, c: c["db_state"]["ledger"][0]["cols"].update(total=19),
            lambda p, c: c["db_state"]["orders"][0]["cols"].update(cents=9),
            lambda p, c: c["db_state"]["requests"].pop(),
            lambda p, c: c["actual"].update(outcome="committed"),
            lambda p, c: p["confidence_scope"].update(compiler_version="0.0.7"),
        ]
        for idx, mutate in enumerate(cases):
            p, c = deepcopy(prev), deepcopy(curr)
            mutate(p, c)
            with self.subTest(case=idx), self.assertRaises(AssertionError):
                assert_w5_v008_reverse_rewind_match(p, c)

    def _write_tape(self, path, frames):
        header = b"{}"
        out = bytearray(b"SLMRUN02")
        out += struct.pack("<IQ", len(header), 0)
        out += header
        for seq, frame in enumerate(frames, 1):
            body = json.dumps(frame).encode()
            out += struct.pack("<IQHQ", len(body), seq, 1, 0)
            out += body
        path.write_bytes(bytes(out))

    def test_tape_has_deltas_parses_db_frames_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            tape = Path(tmp) / "t.slimerun"
            self._write_tape(tape, [
                dict(kind_name="RequestStart", payload=dict(body='{"delta_version":1}')),
            ])
            self.assertFalse(tape_has_deltas(tape))
            self._write_tape(tape, [
                dict(kind_name="TxPrestate", payload=dict(tables=[dict(delta_version=1)])),
            ])
            self.assertTrue(tape_has_deltas(tape))


if __name__ == "__main__":
    unittest.main()
