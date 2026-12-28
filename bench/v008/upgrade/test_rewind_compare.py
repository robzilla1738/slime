"""Unit tests for the pinned 0.0.7 -> 0.0.8 shop-v007.slimerun rewind comparison."""
from copy import deepcopy
import sys
from pathlib import Path
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify import assert_shop_v007_rewind_match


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


if __name__ == "__main__":
    unittest.main()
