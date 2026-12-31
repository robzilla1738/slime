#!/usr/bin/env python3
"""Unit, regression, and negative-control tests for Q07 traceability."""
import copy
import json
from pathlib import Path
import sys
import unittest

TESTS_DIR = Path(__file__).resolve().parent
TOOL_DIR = TESTS_DIR.parent
if str(TOOL_DIR) not in sys.path:
    sys.path.insert(0, str(TOOL_DIR))

import catalog  # noqa: E402
import reconcile  # noqa: E402

DEV_COMMIT = "706a95cc2dcc63e234681e77aa4a4ed1f7420807"
SAMPLE_SHA64 = "a" * 64
SAMPLE_SHA64_B = "b" * 64


def make_receipt(rows, tree, oid, candidate=catalog.BASE, **overrides):
    row = rows[oid]
    rec = {
        "receipt_id": f"rcpt-{oid.replace('/', '-')}",
        "obligation_id": oid,
        "status": "passed",
        "candidate": candidate,
        "host": "macos-arm64",
        "command": f"test-cmd {oid}",
        "evidence_path": row.get("control") or "AGENTS.md",
        "log_sha256": SAMPLE_SHA64,
        "exit_code": 0,
        "prerequisites": ["rust-stable"],
        "prerequisites_met": True,
        "timestamp": "2026-12-31T20:00:00Z",
        "author": "author-one",
        "reviewer": "reviewer-two",
    }
    if "control" in row:
        rec["control_oid"] = tree[row["control"]]
    if "source_oid" in row:
        rec["source_oid"] = tree[row["source"].split("#", 1)[0]]
    rec.update(overrides)
    return rec


def minimal_ledger():
    return {
        "accepted": {
            "R17": {
                "author": "r17-a",
                "reviewer": "r17-r",
                "commit": catalog.BASE,
                "evidence": "AGENTS.md",
            }
        },
        "provisional": {
            "R18": {
                "author": "r18-a",
                "reviewer": "r18-r",
                "second": "r18-s",
                "commit": catalog.BASE,
                "evidence": "AGENTS.md",
                "missed": True,
                "open": "MISSED TARGET: sample latency cap",
            },
            "G01": {
                "author": "g01-a",
                "reviewer": "g01-r",
                "commit": catalog.BASE,
                "evidence": "AGENTS.md",
                "open": "real GPU check",
            },
        },
        "review": {
            "X05": {
                "agent": "x05-a",
                "commit": catalog.BASE,
                "evidence": "AGENTS.md",
            }
        },
        "active": {
            "Q07": {"agent": "helium-q07", "branch": "v0.1.0/work/Q07-reconcile-every-inherited-promise"}
        },
        "held": {},
    }


class TraceabilityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = catalog.build()
        cls.base_tree = catalog.files(catalog.BASE)
        cls.dev_tree = catalog.files(DEV_COMMIT)
        cls.plan = json.loads(catalog.git("show", f"{catalog.BASE}:{catalog.DOCS}/plan.json").decode())
        cls.ledger = minimal_ledger()
        cls.base_report = reconcile.build_report(
            catalog.BASE,
            ledger_ref="synthetic",
            ledger_commit="0" * 40,
            ledger=cls.ledger,
        )
        cls.dev_report = reconcile.build_report(
            DEV_COMMIT,
            ledger_ref="synthetic",
            ledger_commit="0" * 40,
            ledger=cls.ledger,
        )

    def assertErrorCode(self, code, fn, *args, **kwargs):
        with self.assertRaises(reconcile.TraceabilityError) as ctx:
            fn(*args, **kwargs)
        self.assertEqual(ctx.exception.code, code, str(ctx.exception))

    # --- Catalog and snapshot integrity ---

    def test_base_catalog_is_pinned_and_complete(self):
        digest = reconcile.verify_catalog_baseline(self.rows)
        self.assertEqual(len(self.rows), 2015)
        self.assertEqual(digest, reconcile.BASE_CATALOG_SHA256)
        self.assertEqual(len(self.base_report["supplemental"]), 95)
        self.assertEqual(len(self.base_report["summary"]["tickets"]), 28)
        self.assertEqual(len(self.base_report["summary"]["q07_applicable_gates"]), 13)
        self.assertEqual(len(self.base_report["summary"]["missing_originals"]), 21)

    def test_issues_snapshot_validates(self):
        audit = reconcile.verify_issues_snapshot(self.plan)
        self.assertEqual(audit["issues"], 6)
        self.assertEqual(audit["claims"], 73)

    def test_dropped_obligation_fails_baseline_and_snapshot(self):
        trimmed = dict(self.rows)
        trimmed.pop("ticket/01")
        self.assertErrorCode("ERR_CATALOG_DRIFT", reconcile.verify_catalog_baseline, trimmed)

        mutated_report = copy.deepcopy(self.base_report)
        mutated_report["obligations"].pop("ticket/01")
        self.assertErrorCode(
            "ERR_CATALOG_DRIFT",
            reconcile.verify_against_snapshot,
            mutated_report,
            self.base_report,
        )

    def test_altered_obligation_field_fails_snapshot(self):
        mutated = copy.deepcopy(self.base_report)
        mutated["obligations"]["ticket/03"]["required"] = "weakened requirement"
        self.assertErrorCode("ERR_CATALOG_DRIFT", reconcile.verify_against_snapshot, mutated, self.base_report)

    def test_dropped_supplemental_obligation_fails_snapshot(self):
        mutated = copy.deepcopy(self.base_report)
        mutated["supplemental"].pop("supp/import/http")
        self.assertErrorCode("ERR_CATALOG_DRIFT", reconcile.verify_against_snapshot, mutated, self.base_report)

    def test_silent_waiver_transition_fails_snapshot(self):
        mutated = copy.deepcopy(self.base_report)
        mutated["obligations"]["ticket/03"]["status"] = "passed"
        mutated["obligations"]["ticket/03"]["receipt"] = None
        self.assertErrorCode("ERR_SILENT_WAIVER", reconcile.verify_against_snapshot, mutated, self.base_report)

    # --- Determinism, ledger states, and real control drift ---

    def test_report_is_deterministic(self):
        second = reconcile.build_report(
            catalog.BASE,
            ledger_ref="synthetic",
            ledger_commit="0" * 40,
            ledger=self.ledger,
        )
        self.assertEqual(catalog.digest(catalog.encode(self.base_report)), catalog.digest(catalog.encode(second)))

    def test_ledger_acceptance_does_not_grant_blanket_pass(self):
        # ticket/03 is owned solely by accepted R17, yet remains open until candidate-run receipt exists.
        t03 = self.base_report["obligations"]["ticket/03"]
        self.assertTrue(t03["ledger_binding"]["all_order_owners_accepted"])
        self.assertEqual(t03["status"], "ledger-accepted-needs-candidate-run")
        self.assertEqual(self.base_report["summary"]["passed_count"], 0)
        self.assertEqual(self.base_report["release_decision"], "hold")
        # Provisional missed and external remain distinguishable.
        self.assertEqual(self.base_report["obligations"]["order/R18"]["status"], "provisional-missed")
        self.assertEqual(self.base_report["obligations"]["order/G01"]["status"], "provisional-external")
        self.assertEqual(self.base_report["obligations"]["order/X05"]["status"], "in-review")
        self.assertEqual(self.base_report["obligations"]["order/Q07"]["status"], "in-progress")
        # Scorecard gate IDs (A01..A45) must never be misclassified as unclaimed work orders.
        a01 = self.base_report["obligations"]["gate/A01"]
        self.assertEqual(a01["ledger_binding"]["summary"], "gate_or_doc_only")
        self.assertEqual(a01["ledger_binding"]["owners"][0]["kind"], "gate")
        self.assertEqual(a01["status"], "unmeasured")
        t15 = self.base_report["obligations"]["ticket/15"]
        self.assertEqual([o["kind"] for o in t15["ledger_binding"]["owners"]], ["order", "gate"])

    def test_real_control_drift_detected_between_base_and_development(self):
        expected_controls = sum(1 for r in self.rows.values() if "control" in r)
        self.assertEqual(self.base_report["summary"]["control_drift"].get("unchanged", 0), expected_controls)
        self.assertEqual(self.base_report["summary"]["control_drift"].get("modified", 0), 0)
        self.assertEqual(self.dev_report["summary"]["control_drift"].get("modified", 0), 4)
        drifted_ids = {d["id"] for d in self.dev_report["summary"]["control_drifts"]}
        self.assertEqual(drifted_ids, {"ticket/06", "ticket/07", "ticket/09", "ticket/11"})
        self.assertTrue(self.dev_report["summary"]["candidate_r19_notes"]["docs/v0.1.0/evidence/orders/R19/candidate-6-failures.md"])
        self.assertFalse(self.base_report["summary"]["candidate_r19_notes"]["docs/v0.1.0/evidence/orders/R19/candidate-6-failures.md"])

    # --- Positive receipt controls ---

    def test_valid_per_item_receipt_passes_single_obligation(self):
        rec = make_receipt(self.rows, self.base_tree, "ticket/03")
        bundle = {"catalog_sha256": reconcile.BASE_CATALOG_SHA256, "receipts": [rec]}
        report = reconcile.build_report(
            catalog.BASE, ledger_ref="synthetic", ledger_commit="0" * 40,
            ledger=self.ledger, receipts_payload=bundle,
        )
        self.assertEqual(report["obligations"]["ticket/03"]["status"], "passed")
        self.assertEqual(report["obligations"]["ticket/01"]["status"], "unclaimed")
        self.assertEqual(report["summary"]["passed_count"], 1)
        self.assertEqual(report["summary"]["unresolved_count"], 2014)
        self.assertEqual(report["release_decision"], "hold")

    def test_declined_stays_distinct_from_pending_and_passed(self):
        rec = {
            "receipt_id": "decl-1",
            "obligation_id": "trial/linux-x86_64-primary/rust/W1_stream_log",
            "status": "declined",
            "candidate": catalog.BASE,
            "reason": "owner deferred paid host run",
            "decided_by": "project-owner",
        }
        report = reconcile.build_report(
            catalog.BASE, ledger_ref="synthetic", ledger_commit="0" * 40,
            ledger=self.ledger, receipts_payload=[rec],
        )
        self.assertEqual(report["obligations"][rec["obligation_id"]]["status"], "declined")
        self.assertEqual(report["summary"]["passed_count"], 0)

    def test_packaging_rehearsal_leaves_public_distribution_unauthorized(self):
        rec = make_receipt(self.rows, self.base_tree, "ticket/09", host="linux-x86_64")
        report = reconcile.build_report(
            catalog.BASE, ledger_ref="synthetic", ledger_commit="0" * 40,
            ledger=self.ledger, receipts_payload=[rec],
        )
        self.assertEqual(report["obligations"]["ticket/09"]["status"], "passed")
        self.assertEqual(report["obligations"]["distribution/public"]["status"], "unauthorized")
        self.assertFalse(report["publication_authorized"])

    def test_verified_unsupported_keeps_unsupported_state(self):
        oid = "target/xtensa-esp32-none-elf"
        rec = make_receipt(
            self.rows, self.base_tree, oid,
            status="verified-unsupported",
            host="linux-x86_64",
            reason="confirmed explicit refusal diagnostic without host fallback",
        )
        report = reconcile.build_report(
            catalog.BASE, ledger_ref="synthetic", ledger_commit="0" * 40,
            ledger=self.ledger, receipts_payload=[rec],
        )
        self.assertEqual(report["obligations"][oid]["status"], "unsupported-verified")
        self.assertEqual(report["summary"]["passed_count"], 0)

    def test_drifted_control_accepted_only_with_explicit_attestation(self):
        rec = make_receipt(
            self.rows, self.dev_tree, "ticket/06",
            candidate=DEV_COMMIT,
            drift_attested=True,
            drift_reason="reviewed test expansion in l07_raised_bar_math.rs",
        )
        bound = reconcile.validate_receipts(self.rows, DEV_COMMIT, self.dev_tree, [rec])
        self.assertIn("ticket/06", bound)

    # --- Negative receipt controls ---

    def test_rejects_bad_catalog_sha_in_bundle(self):
        rec = make_receipt(self.rows, self.base_tree, "ticket/03")
        bundle = {"catalog_sha256": "0" * 64, "receipts": [rec]}
        self.assertErrorCode("ERR_CATALOG_DRIFT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, bundle)

    def test_rejects_blanket_suite_pass_and_obligation_ids_list(self):
        rec_list = make_receipt(self.rows, self.base_tree, "ticket/03", obligation_ids=["ticket/01", "ticket/03"])
        self.assertErrorCode("ERR_BLANKET_RECEIPT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [rec_list])

        r1 = make_receipt(self.rows, self.base_tree, "ticket/01", command="cargo test --workspace", log_sha256=SAMPLE_SHA64)
        r2 = make_receipt(self.rows, self.base_tree, "ticket/03", command="cargo test --workspace", log_sha256=SAMPLE_SHA64)
        self.assertErrorCode("ERR_BLANKET_RECEIPT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [r1, r2])

        # Reusing the same log digest even with different command labels must also fail.
        r3 = make_receipt(self.rows, self.base_tree, "ticket/01", command="cargo test --workspace # ticket/01", log_sha256=SAMPLE_SHA64)
        r4 = make_receipt(self.rows, self.base_tree, "ticket/03", command="cargo test --workspace # ticket/03", log_sha256=SAMPLE_SHA64)
        self.assertErrorCode("ERR_BLANKET_RECEIPT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [r3, r4])

    def test_rejects_duplicate_receipt_id_and_duplicate_obligation(self):
        r1 = make_receipt(self.rows, self.base_tree, "ticket/01", receipt_id="dup", log_sha256=SAMPLE_SHA64)
        r2 = make_receipt(self.rows, self.base_tree, "ticket/03", receipt_id="dup", log_sha256=SAMPLE_SHA64_B)
        self.assertErrorCode("ERR_DUPLICATE_RECEIPT_ID", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [r1, r2])

        r3 = make_receipt(self.rows, self.base_tree, "ticket/03", receipt_id="one", log_sha256=SAMPLE_SHA64)
        r4 = make_receipt(self.rows, self.base_tree, "ticket/03", receipt_id="two", log_sha256=SAMPLE_SHA64_B)
        self.assertErrorCode("ERR_DUPLICATE_OBLIGATION_RECEIPT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [r3, r4])

    def test_rejects_stale_candidate_and_short_sha(self):
        stale = make_receipt(self.rows, self.base_tree, "ticket/03", candidate=catalog.BASE)
        self.assertErrorCode("ERR_WRONG_CANDIDATE", reconcile.validate_receipts, self.rows, DEV_COMMIT, self.dev_tree, [stale])

        short = make_receipt(self.rows, self.base_tree, "ticket/03", candidate=catalog.BASE[:12])
        self.assertErrorCode("ERR_WRONG_CANDIDATE", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [short])

    def test_rejects_missing_evidence_and_silent_waiver(self):
        miss = make_receipt(self.rows, self.base_tree, "ticket/03", evidence_path="does/not/exist.log")
        self.assertErrorCode("ERR_MISSING_EVIDENCE", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [miss])

        waived = make_receipt(self.rows, self.base_tree, "ticket/03", waived=True)
        self.assertErrorCode("ERR_SILENT_WAIVER", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [waived])

    def test_rejects_unattested_control_drift(self):
        stale_ctrl = make_receipt(
            self.rows, self.base_tree, "ticket/06", candidate=DEV_COMMIT,
        )
        self.assertErrorCode("ERR_CONTROL_DRIFT", reconcile.validate_receipts, self.rows, DEV_COMMIT, self.dev_tree, [stale_ctrl])

        unattested = make_receipt(
            self.rows, self.dev_tree, "ticket/06", candidate=DEV_COMMIT,
        )
        self.assertErrorCode("ERR_CONTROL_DRIFT", reconcile.validate_receipts, self.rows, DEV_COMMIT, self.dev_tree, [unattested])

    def test_rejects_unsupported_hosts_and_mock_devices(self):
        win_oid = next(k for k in self.rows if k.startswith("windows/"))
        bad_win = make_receipt(self.rows, self.base_tree, win_oid, host="macos-arm64")
        self.assertErrorCode("ERR_UNSUPPORTED_HOST", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [bad_win])

        bad_ios = make_receipt(self.rows, self.base_tree, "target/ios-arm64", host="ios-arm64-simulator")
        self.assertErrorCode("ERR_UNSUPPORTED_HOST", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [bad_ios])

        bad_mock = make_receipt(self.rows, self.base_tree, "ticket/03", host="mock-gpu-host")
        self.assertErrorCode("ERR_UNSUPPORTED_HOST", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [bad_mock])

        bad_prereq = make_receipt(self.rows, self.base_tree, "ticket/03", prerequisites_met=False)
        self.assertErrorCode("ERR_MISSING_PREREQUISITE", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [bad_prereq])

    def test_rejects_fake_pass_on_blocked_categories(self):
        miss = make_receipt(self.rows, self.base_tree, "missing/linux-programs")
        self.assertErrorCode("ERR_MISSING_ORIGINAL", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [miss])

        pub = make_receipt(self.rows, self.base_tree, "distribution/public")
        self.assertErrorCode("ERR_UNAUTHORIZED_PUBLICATION", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [pub])

        pkg_pub = make_receipt(self.rows, self.base_tree, "distribution/public", packaging_rehearsal=True)
        self.assertErrorCode("ERR_PACKAGING_NOT_PUBLICATION", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [pkg_pub])

        unsup = make_receipt(self.rows, self.base_tree, "target/xtensa-esp32-none-elf", host="xtensa-esp32-none-elf")
        self.assertErrorCode("ERR_UNSUPPORTED_AS_PASSED", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [unsup])

        ext_oid = next(k for k in self.rows if k.startswith("external/"))
        ext = make_receipt(self.rows, self.base_tree, ext_oid)
        self.assertErrorCode("ERR_EXTERNAL_NOT_CLOSED", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [ext])

    def test_rejects_self_review_nonzero_exit_and_blank_declined_reason(self):
        self_rev = make_receipt(self.rows, self.base_tree, "ticket/03", author="same", reviewer="SAME")
        self.assertErrorCode("ERR_SELF_REVIEW", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [self_rev])

        no_author = make_receipt(self.rows, self.base_tree, "ticket/03", author="")
        self.assertErrorCode("ERR_INCOMPLETE_RECEIPT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [no_author])

        nonzero = make_receipt(self.rows, self.base_tree, "ticket/03", exit_code=1)
        self.assertErrorCode("ERR_NONZERO_EXIT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [nonzero])

        bool_exit = make_receipt(self.rows, self.base_tree, "ticket/03", exit_code=False)
        self.assertErrorCode("ERR_NONZERO_EXIT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [bool_exit])

        float_exit = make_receipt(self.rows, self.base_tree, "ticket/03", exit_code=0.0)
        self.assertErrorCode("ERR_NONZERO_EXIT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [float_exit])

        unsup_bool = make_receipt(
            self.rows, self.base_tree, "target/xtensa-esp32-none-elf",
            status="verified-unsupported", exit_code=False, reason="refusal",
        )
        self.assertErrorCode("ERR_NONZERO_EXIT", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [unsup_bool])

        bad_decl = {
            "receipt_id": "decl-bad",
            "obligation_id": "trial/linux-x86_64-primary/rust/W1_stream_log",
            "status": "declined",
            "candidate": catalog.BASE,
            "reason": "",
            "decided_by": "project-owner",
        }
        self.assertErrorCode("ERR_DECLINED_MISSING_REASON", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [bad_decl])

    def test_rejects_unattested_source_drift_and_forged_snapshot_transitions(self):
        # ci/01 has no control file; tools/ci.sh drifted between 6788a5b2 and 706a95cc.
        stale_src = make_receipt(self.rows, self.base_tree, "ci/01", candidate=DEV_COMMIT)
        self.assertErrorCode("ERR_SOURCE_DRIFT", reconcile.validate_receipts, self.rows, DEV_COMMIT, self.dev_tree, [stale_src])

        unattested_src = make_receipt(self.rows, self.dev_tree, "ci/01", candidate=DEV_COMMIT)
        self.assertErrorCode("ERR_SOURCE_DRIFT", reconcile.validate_receipts, self.rows, DEV_COMMIT, self.dev_tree, [unattested_src])

        attested_src = make_receipt(
            self.rows, self.dev_tree, "ci/01", candidate=DEV_COMMIT,
            drift_attested=True, drift_reason="reviewed tools/ci.sh change in candidate 706a95cc",
        )
        self.assertIn("ci/01", reconcile.validate_receipts(self.rows, DEV_COMMIT, self.dev_tree, [attested_src]))

        # Mutated supplemental field and added supplemental key must fail.
        mut_supp = copy.deepcopy(self.base_report)
        mut_supp["supplemental"]["supp/import/http"]["owners"] = ["Q10"]
        self.assertErrorCode("ERR_CATALOG_DRIFT", reconcile.verify_against_snapshot, mut_supp, self.base_report, self.base_tree)

        add_supp = copy.deepcopy(self.base_report)
        add_supp["supplemental"]["supp/extra"] = dict(add_supp["supplemental"]["supp/import/http"], id="supp/extra")
        self.assertErrorCode("ERR_CATALOG_DRIFT", reconcile.verify_against_snapshot, add_supp, self.base_report, self.base_tree)

        # Forged receipt on missing-original and unreceipted declined transition must fail.
        forged_miss = copy.deepcopy(self.base_report)
        forged_miss["obligations"]["missing/everyday/01"]["status"] = "passed"
        forged_miss["obligations"]["missing/everyday/01"]["receipt"] = {"forged": True}
        self.assertErrorCode("ERR_SILENT_WAIVER", reconcile.verify_against_snapshot, forged_miss, self.base_report, self.base_tree)

        unreceipted_decl = copy.deepcopy(self.base_report)
        unreceipted_decl["obligations"]["ticket/01"]["status"] = "declined"
        unreceipted_decl["obligations"]["ticket/01"]["receipt"] = None
        self.assertErrorCode("ERR_SILENT_WAIVER", reconcile.verify_against_snapshot, unreceipted_decl, self.base_report, self.base_tree)

    def test_canonical_digest_matches_with_or_without_live_issue_metadata(self):
        with_live = copy.deepcopy(self.base_report)
        with_live["issues_audit"]["live_checked"] = True
        with_live["issues_audit"]["live"] = [{"number": 2, "matched": True}]
        self.assertEqual(
            reconcile.canonical_report_sha256(self.base_report),
            reconcile.canonical_report_sha256(with_live),
        )

    def test_host_cross_os_and_gpu_refusals(self):
        self.assertFalse(reconcile.host_satisfies("linux-x86_64", "macos-arm64", "linux/1"))
        self.assertFalse(reconcile.host_satisfies("linux-arm64-gnu", "linux-x86_64", "target/linux-arm64-gnu"))
        self.assertFalse(reconcile.host_satisfies("macos-x86_64", "macos-arm64", "target/macos-x86_64"))
        self.assertTrue(reconcile.host_satisfies("linux-x86_64", "linux-x86_64-gnu", "linux/1"))
        self.assertFalse(reconcile.host_satisfies("macos-arm64", "macos-arm64-cpu-only", "capability/macos-arm64/webgpu"))
        self.assertFalse(reconcile.host_satisfies("owner-hardware", "linux-x86_64", "external/G08/1"))

    def test_external_closes_only_with_owner_closure_and_evidence(self):
        ext_hw = next(k for k, v in self.rows.items() if v["initial"] == "needs-hardware")
        self_closed = make_receipt(
            self.rows, self.base_tree, ext_hw,
            host="linux-x86_64",
            external_closed_by="author-one",
            external_evidence="AGENTS.md",
        )
        self.assertErrorCode("ERR_EXTERNAL_NOT_CLOSED", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [self_closed])

        sim_closed = make_receipt(
            self.rows, self.base_tree, ext_hw,
            host="ios-simulator",
            external_closed_by="project-owner",
            external_evidence="AGENTS.md",
        )
        self.assertErrorCode("ERR_UNSUPPORTED_HOST", reconcile.validate_receipts, self.rows, catalog.BASE, self.base_tree, [sim_closed])

        ok_closed = make_receipt(
            self.rows, self.base_tree, ext_hw,
            host="linux-x86_64",
            external_closed_by="project-owner",
            external_evidence="AGENTS.md",
        )
        self.assertIn(ext_hw, reconcile.validate_receipts(self.rows, catalog.BASE, self.base_tree, [ok_closed]))

    def test_cli_verify_against_and_strict_sha(self):
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            snap = Path(tmp) / "base.json"
            bad_ledger = Path(tmp) / "ledger.json"
            bad_rcpts = Path(tmp) / "receipts.json"
            bad_ledger.write_text(json.dumps(self.ledger), encoding="utf-8")
            bad_rcpts.write_text(json.dumps([make_receipt(self.rows, self.base_tree, "distribution/public")]), encoding="utf-8")
            cmd = [sys.executable, "-B", str(TOOL_DIR / "reconcile.py")]
            ok = subprocess.run(
                cmd + ["--candidate", catalog.BASE, "--strict-sha", "--ledger-file", str(bad_ledger), "--out", str(snap)],
                capture_output=True, text=True,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            ver = subprocess.run(
                cmd + ["--candidate", catalog.BASE, "--strict-sha", "--ledger-file", str(bad_ledger), "--verify-against", str(snap)],
                capture_output=True, text=True,
            )
            self.assertEqual(ver.returncode, 0, ver.stderr)
            short = subprocess.run(
                cmd + ["--candidate", catalog.BASE[:12], "--strict-sha", "--ledger-file", str(bad_ledger)],
                capture_output=True, text=True,
            )
            self.assertEqual(short.returncode, 2)
            self.assertIn("ERR_INVALID_COMMIT", short.stderr)
            pub = subprocess.run(
                cmd + ["--candidate", catalog.BASE, "--strict-sha", "--ledger-file", str(bad_ledger), "--receipts", str(bad_rcpts)],
                capture_output=True, text=True,
            )
            self.assertEqual(pub.returncode, 2)
            self.assertIn("ERR_UNAUTHORIZED_PUBLICATION", pub.stderr)


if __name__ == "__main__":
    unittest.main()
