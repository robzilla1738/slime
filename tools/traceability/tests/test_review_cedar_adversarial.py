"""Blind adversarial review tests for Q07 traceability reconciliation (reviewer-cedar)."""
import copy
import json
from pathlib import Path
import sys
import unittest

TOOLS = Path(__file__).resolve().parents[1]
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import catalog  # noqa: E402
import reconcile  # noqa: E402

CANDIDATE = "706a95cc2dcc63e234681e77aa4a4ed1f7420807"
LEDGER_COMMIT = "90d918a852323330e9482e392c556931aacedf29"
SUMMARY_PATH = Path(__file__).resolve().parents[3] / "docs/v0.1.0/traceability/summary-706a95cc.json"


def _bundle(items):
    return {
        "catalog_sha256": reconcile.BASE_CATALOG_SHA256,
        "receipts": items,
    }


def _valid_receipt(rows, tree, oid="ticket/01", **overrides):
    row = rows[oid]
    rec = {
        "receipt_id": f"rcpt-{oid.replace('/', '-')}",
        "obligation_id": oid,
        "status": "passed",
        "candidate": CANDIDATE,
        "command": f"cargo test --locked {oid}",
        "evidence_path": "docs/v0.1.0/evidence/orders/R19/README.md",
        "host": "macos-arm64",
        "author": "alice-author",
        "reviewer": "bob-reviewer",
        "log_sha256": "a" * 64,
        "timestamp": "2026-12-31T20:00:00Z",
        "prerequisites": ["rust-stable"],
        "prerequisites_met": True,
        "exit_code": 0,
    }
    if "control" in row:
        rec["control_oid"] = tree[row["control"]]
    if "source_oid" in row:
        rec["source_oid"] = tree[row["source"].split("#", 1)[0]]
    rec.update(overrides)
    return rec


class ReviewCedarAdversarialTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = catalog.build()
        cls.tree = catalog.files(CANDIDATE)
        _, _, cls.ledger = reconcile.load_ledger(ledger_ref=LEDGER_COMMIT)
        cls.base_report = reconcile.build_report(
            CANDIDATE,
            ledger_ref=LEDGER_COMMIT,
            ledger_commit=LEDGER_COMMIT,
            ledger=cls.ledger,
        )

    def _assert_rejected(self, payload, expected_code=None):
        with self.assertRaises(reconcile.TraceabilityError) as ctx:
            reconcile.validate_receipts(self.rows, CANDIDATE, self.tree, payload)
        if expected_code is not None:
            self.assertEqual(ctx.exception.code, expected_code)

    def test_valid_single_item_receipt_control(self):
        rec = _valid_receipt(self.rows, self.tree, "ticket/01")
        bound = reconcile.validate_receipts(self.rows, CANDIDATE, self.tree, _bundle([rec]))
        self.assertEqual(set(bound), {"ticket/01"})

    def test_boolean_false_exit_code_rejected_on_passed(self):
        # In Python, False == 0; a boolean must never satisfy exit_code == 0.
        rec = _valid_receipt(self.rows, self.tree, "ticket/01", exit_code=False)
        self._assert_rejected(_bundle([rec]), "ERR_NONZERO_EXIT")

    def test_boolean_false_exit_code_rejected_on_verified_unsupported(self):
        rec = _valid_receipt(
            self.rows,
            self.tree,
            "capability/android-arm64/desktop",
            status="verified-unsupported",
            reason="confirmed explicit unsupported diagnosis",
            exit_code=False,
        )
        self._assert_rejected(_bundle([rec]), "ERR_NONZERO_EXIT")

    def test_boolean_true_and_string_zero_exit_codes_rejected(self):
        for bad in (True, "0", None):
            with self.subTest(exit_code=bad):
                rec = _valid_receipt(self.rows, self.tree, "ticket/01", exit_code=bad)
                self._assert_rejected(_bundle([rec]), "ERR_NONZERO_EXIT")

    def test_float_zero_exit_code_rejected(self):
        rec = _valid_receipt(self.rows, self.tree, "ticket/01", exit_code=0.0)
        self._assert_rejected(_bundle([rec]), "ERR_NONZERO_EXIT")

    def test_reused_log_sha256_across_obligations_with_renamed_command_rejected(self):
        shared_digest = "b" * 64
        r1 = _valid_receipt(
            self.rows,
            self.tree,
            "ticket/01",
            command="cargo test --workspace # ticket/01",
            log_sha256=shared_digest,
        )
        r2 = _valid_receipt(
            self.rows,
            self.tree,
            "ticket/02",
            command="cargo test --workspace # ticket/02",
            log_sha256=shared_digest,
        )
        self._assert_rejected(_bundle([r1, r2]), "ERR_BLANKET_RECEIPT")

    def test_missing_author_cannot_bypass_self_review(self):
        rec = _valid_receipt(self.rows, self.tree, "ticket/01")
        del rec["author"]
        self._assert_rejected(_bundle([rec]))

    def test_missing_author_cannot_bypass_external_self_closure(self):
        rec = _valid_receipt(
            self.rows,
            self.tree,
            "external/E01/1",
            external_closed_by="bob-reviewer",
            external_evidence="docs/v0.1.0/evidence/orders/R19/README.md",
        )
        del rec["author"]
        self._assert_rejected(_bundle([rec]))

    def test_unattested_control_drift_rejected_on_all_four_drifted_tickets(self):
        for oid in ("ticket/06", "ticket/07", "ticket/09", "ticket/11"):
            with self.subTest(oid=oid):
                rec = _valid_receipt(self.rows, self.tree, oid)
                self._assert_rejected(_bundle([rec]), "ERR_CONTROL_DRIFT")

    def test_unattested_source_drift_blocks_pass_without_control(self):
        # ci/01 has no control; its pinned source tools/ci.sh is modified at CANDIDATE.
        rec = _valid_receipt(self.rows, self.tree, "ci/01")
        self._assert_rejected(_bundle([rec]), "ERR_SOURCE_DRIFT")
        stale = _valid_receipt(self.rows, self.tree, "ci/01", source_oid=self.rows["ci/01"]["source_oid"],
                               drift_attested=True, drift_reason="reviewed ci.sh change")
        self._assert_rejected(_bundle([stale]), "ERR_SOURCE_DRIFT")
        attested = _valid_receipt(self.rows, self.tree, "ci/01", drift_attested=True,
                                  drift_reason="reviewed ci.sh step renumbering")
        bound = reconcile.validate_receipts(self.rows, CANDIDATE, self.tree, _bundle([attested]))
        self.assertEqual(set(bound), {"ci/01"})

    def test_non_physical_and_compat_layer_hosts_rejected(self):
        for bad_host in ("macos-arm64-simulator", "macos-arm64-rosetta", "windows-x86_64-wine", "linux-x86_64-qemu"):
            with self.subTest(host=bad_host):
                rec = _valid_receipt(self.rows, self.tree, "ticket/01", host=bad_host)
                self._assert_rejected(_bundle([rec]), "ERR_UNSUPPORTED_HOST")

    def test_gpu_obligation_rejects_cpu_only_and_software_hosts(self):
        for bad_host in ("macos-arm64-cpu-only", "macos-arm64-software", "macos-arm64-headless"):
            with self.subTest(host=bad_host):
                rec = _valid_receipt(
                    self.rows,
                    self.tree,
                    "external/G08/1",
                    host=bad_host,
                    external_closed_by="project-owner",
                    external_evidence="docs/v0.1.0/evidence/orders/R19/README.md",
                )
                self._assert_rejected(_bundle([rec]), "ERR_UNSUPPORTED_HOST")

    def test_distribution_public_rejects_pass_unsupported_and_rehearsal(self):
        rec_pass = _valid_receipt(self.rows, self.tree, "distribution/public")
        self._assert_rejected(_bundle([rec_pass]), "ERR_UNAUTHORIZED_PUBLICATION")
        rec_rehearsal = _valid_receipt(self.rows, self.tree, "distribution/public", packaging_rehearsal=True)
        self._assert_rejected(_bundle([rec_rehearsal]), "ERR_PACKAGING_NOT_PUBLICATION")
        rec_unsupp = _valid_receipt(
            self.rows,
            self.tree,
            "distribution/public",
            status="verified-unsupported",
            reason="trying to close publication gate as unsupported",
        )
        self._assert_rejected(_bundle([rec_unsupp]), "ERR_INVALID_STATUS")

    def test_verify_against_snapshot_rejects_supplemental_field_mutation(self):
        mutated = copy.deepcopy(self.base_report)
        mutated["supplemental"]["supp/import/http"]["owners"] = ["Q07"]
        with self.assertRaises(reconcile.TraceabilityError) as ctx:
            reconcile.verify_against_snapshot(mutated, self.base_report)
        self.assertEqual(ctx.exception.code, "ERR_CATALOG_DRIFT")

    def test_verify_against_snapshot_rejects_forged_receipt_on_missing_original(self):
        mutated = copy.deepcopy(self.base_report)
        mutated["obligations"]["missing/everyday/01"]["status"] = "passed"
        mutated["obligations"]["missing/everyday/01"]["receipt"] = {"forged": True}
        with self.assertRaises(reconcile.TraceabilityError):
            reconcile.verify_against_snapshot(mutated, self.base_report)

    def test_verify_against_snapshot_rejects_unreceipted_declined_waiver(self):
        mutated = copy.deepcopy(self.base_report)
        mutated["obligations"]["ticket/01"]["status"] = "declined"
        with self.assertRaises(reconcile.TraceabilityError):
            reconcile.verify_against_snapshot(mutated, self.base_report)

    def test_report_determinism_and_committed_summary_match(self):
        r2 = reconcile.build_report(
            CANDIDATE,
            ledger_ref=LEDGER_COMMIT,
            ledger_commit=LEDGER_COMMIT,
            ledger=self.ledger,
        )
        d1 = catalog.digest(catalog.encode(self.base_report))
        d2 = catalog.digest(catalog.encode(r2))
        self.assertEqual(d1, d2)
        committed = json.loads(SUMMARY_PATH.read_text(encoding="utf-8"))
        self.assertEqual(committed["canonical_report_sha256"], reconcile.canonical_report_sha256(self.base_report))
        self.assertEqual(committed["candidate_commit"], CANDIDATE)
        self.assertEqual(committed["ledger_commit"], LEDGER_COMMIT)
        self.assertFalse(committed["publication_authorized"])
        self.assertEqual(committed["release_decision"], "hold")
        self.assertEqual(committed["summary"]["total_obligations"], 2015)
        self.assertEqual(committed["summary"]["supplemental_count"], 95)


if __name__ == "__main__":
    unittest.main()
