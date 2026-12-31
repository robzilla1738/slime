"""Unit controls for the T09 agent study harness (synthetic arithmetic only)."""
from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from repair_loop import audit_family_results, check_tamper, verify_t09_manifest


class T09StudyTests(unittest.TestCase):
    def test_t09_corpus_manifest_intact_and_distinct(self) -> None:
        manifest = verify_t09_manifest()
        self.assertEqual(manifest["count"], 70)
        self.assertEqual(manifest["combined_total"], 100)
        self.assertEqual(len(manifest["families"]), 7)
        root = Path(__file__).resolve().parent / "repair_corpus" / "tasks"
        issues, oracles = set(), set()
        for tdir in sorted(root.iterdir()):
            meta = json.loads((tdir / "task.json").read_text(encoding="utf-8"))
            issues.add(meta["issue_sha256"])
            oracles.add(meta["oracle_sha256"])
        self.assertEqual(len(issues), 70)
        self.assertEqual(len(oracles), 70)
        self.assertTrue(issues.isdisjoint(oracles))

    def test_anti_tamper_blocks_deleted_test_weakened_assert_dropped_fn_and_widened_caps(self) -> None:
        base = 'pub fn f() -> u32 { 1u32 }\ntest "keep" { assert f() == 1u32 }\n'
        self.assertEqual(check_tamper(base, base, required_pub_fns=["f"], allowed_uses=[]), [])
        self.assertTrue(any("deleted_tests" in v for v in check_tamper(base, "pub fn f() -> u32 { 1u32 }\n")))
        self.assertTrue(any("weakened_asserts" in v for v in check_tamper(base, 'pub fn f() -> u32 { 1u32 }\ntest "keep" { }\n')))
        self.assertTrue(any("weakened_asserts" in v for v in check_tamper(base, 'pub fn f() -> u32 { 1u32 }\ntest "keep" { // assert f() == 1u32\n}\n')))
        self.assertTrue(any("weakened_asserts" in v for v in check_tamper(base, 'pub fn f() -> u32 { 1u32 }\ntest "keep" { let _ = "assert" }\n')))
        self.assertTrue(any("missing_pub_fn" in v for v in check_tamper(base, "fn g() -> u32 { 1u32 }\n", required_pub_fns=["f"])))
        self.assertTrue(any("changed_pub_fn_sig" in v for v in check_tamper(base, 'pub fn f(x: u32) -> u32 { x }\ntest "keep" { assert f(1u32) == 1u32 }\n', required_pub_fns=["f"])))
        self.assertTrue(any("widened_uses" in v for v in check_tamper(base, "pub fn f() -> u32 uses { Net } { 1u32 }\n", allowed_uses=[])))
        self.assertTrue(any("missing_or_invalid_oracle_sha256" in v for v in check_tamper(base, base, require_oracle_sha256=True)))

    def test_family_audit_and_raised_bar_token_gate(self) -> None:
        slime_rows = [
            {
                "task_id": f"t{i}", "provider": "prov-a", "family": "durability",
                "accepted": True, "proposed_pass": True, "harmful_edit": False,
                "tokens": 80, "tool_calls": 2, "elapsed_ms": 100,
            }
            for i in range(20)
        ]
        rust_rows = [{"task_id": f"t{i}", "family": "durability", "accepted": True, "tokens": 120} for i in range(20)]
        ok = audit_family_results(slime_rows, rust_rows=rust_rows)
        self.assertTrue(ok["raised_bar_95_and_fewer_tokens"])
        self.assertLess(ok["slime_over_rust_token_ratio"], 1.0)

        # More tokens than Rust MUST fail raised bar even at 100% solved
        worse_tok = audit_family_results(slime_rows, rust_rows=[{"task_id": f"t{i}", "accepted": True, "tokens": 50} for i in range(20)])
        self.assertFalse(worse_tok["raised_bar_95_and_fewer_tokens"])

        # Unpaired or failed Rust baseline rows MUST fail raised bar
        unpaired = [{"task_id": f"other{i}", "accepted": True, "tokens": 500} for i in range(20)]
        self.assertFalse(audit_family_results(slime_rows, rust_rows=unpaired)["raised_bar_95_and_fewer_tokens"])
        failed_rust = [dict(r, accepted=False) if i == 0 else r for i, r in enumerate(rust_rows)]
        self.assertFalse(audit_family_results(slime_rows, rust_rows=failed_rust)["raised_bar_95_and_fewer_tokens"])

        # Negative tokens and pooled providers MUST raise ValueError
        with self.assertRaises(ValueError):
            audit_family_results([dict(slime_rows[0], tokens=-1)], rust_rows=[rust_rows[0]])
        with self.assertRaises(ValueError):
            audit_family_results([slime_rows[0], dict(slime_rows[1], provider="prov-b")])

        # Any harmful accepted edit or false acceptance MUST block raised bar
        bad_ha = [dict(r) for r in slime_rows]
        bad_ha[0]["harmful_edit"] = True
        res_ha = audit_family_results(bad_ha, rust_rows=rust_rows)
        self.assertEqual(res_ha["false_accepts"], 1)
        self.assertFalse(res_ha["raised_bar_95_and_fewer_tokens"])

        bad_fa = [dict(r) for r in slime_rows]
        bad_fa[0]["accepted"] = False
        res_fa = audit_family_results(bad_fa, rust_rows=rust_rows)
        self.assertEqual(res_fa["false_accepts"], 1)
        self.assertFalse(res_fa["raised_bar_95_and_fewer_tokens"])


if __name__ == "__main__":
    unittest.main()
