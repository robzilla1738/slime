"""Independent Q10 blind review adversarial checks (helium-q10-reviewer)."""

from __future__ import annotations

import copy
import importlib.util
import json
import pathlib
import re
import subprocess
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[4]
VERIFY_PATH = REPO_ROOT / "bench/v010/q10/verify_candidate.py"
DOSSIER_PATH = REPO_ROOT / "docs/v0.1.0/evidence/orders/Q10/README.md"
PLAN_PATH = REPO_ROOT / "docs/v0.1.0/plan.json"
FEATURES_JSON_PATH = REPO_ROOT / "docs/v0.1.0/feature-evidence.json"

SL = chr(47)
BS = chr(92)
PERSONAL_RE = re.compile(
    rf"(?:{SL}Users{SL}[A-Za-z0-9._-]+|{SL}home{SL}[A-Za-z0-9._-]+|"
    rf"[A-Za-z]:{BS}{BS}Users{BS}{BS}[A-Za-z0-9._-]+|[A-Za-z]:{SL}Users{SL}[A-Za-z0-9._-]+)",
    re.IGNORECASE,
)
SECRET_RE = re.compile(
    r"(?:ghp" + r"_[A-Za-z0-9]{16,}|github_pat" + r"_[A-Za-z0-9_]{16,}|"
    r"sk" + r"-[A-Za-z0-9_-]{16,}|AKIA" + r"[0-9A-Z]{16})"
)


def _load_verify():
    spec = importlib.util.spec_from_file_location("verify_candidate_helium_rev", VERIFY_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class HeliumQ10IndependentReviewTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.vc = _load_verify()
        cls.dossier = DOSSIER_PATH.read_text(encoding="utf-8")
        cls.plan = json.loads(PLAN_PATH.read_text(encoding="utf-8"))
        cls.ledger = json.loads(
            subprocess.check_output(
                ["git", "-C", str(REPO_ROOT), "show", f"{cls.vc.LEDGER_SHA}:ledger.json"],
                text=True,
            )
        )

    def test_no_personal_paths_or_tokens_in_q10_docs_and_evidence(self) -> None:
        targets = [
            REPO_ROOT / "docs/v0.1.0/FEATURES.md",
            REPO_ROOT / "docs/v0.1.0/HANDOFF.md",
            REPO_ROOT / "docs/v0.1.0/QUALIFICATION-BACKLOG.md",
            FEATURES_JSON_PATH,
        ]
        q10_dir = REPO_ROOT / "docs/v0.1.0/evidence/orders/Q10"
        for p in sorted(q10_dir.rglob("*")):
            if p.is_file():
                targets.append(p)
        for path in targets:
            text = path.read_text(encoding="utf-8")
            rel = path.relative_to(REPO_ROOT).as_posix()
            self.assertIsNone(PERSONAL_RE.search(text), f"personal path in {rel}")
            self.assertIsNone(SECRET_RE.search(text), f"secret token in {rel}")

    def test_dossier_pins_exact_45_open_gates_and_honest_states(self) -> None:
        open_gates = re.findall(r"(?m)^\| `(A\d{2})` \|[^\n]+\| OPEN \|$", self.dossier)
        self.assertEqual(open_gates, [f"A{i:02d}" for i in range(1, 46)])
        self.assertIn(f"**Candidate base revision:** `{self.vc.CANDIDATE_BASE_SHA}`", self.dossier)
        self.assertIn(f"**Ledger snapshot:** `{self.vc.LEDGER_SHA}`", self.dossier)
        self.assertIn("**Internal decision:** **`HOLD`**", self.dossier)
        self.assertIn("**Publication authorized:** false", self.dossier)

        features = json.loads(FEATURES_JSON_PATH.read_text(encoding="utf-8"))
        for missing_id in ("D09", "Z01", "Z02", "Z03"):
            self.assertEqual(features[missing_id]["state"], "Missing functionality", missing_id)
        self.assertEqual(features["Q10"]["state"], "In progress")

        for rel_file in features.values():
            proof = rel_file.get("proof", "")
            if proof and not proof.startswith("http"):
                self.assertTrue(
                    (REPO_ROOT / "docs/v0.1.0" / proof).is_file(),
                    f"broken local proof link in feature-evidence.json: {proof}",
                )

    def test_verify_candidate_fails_closed_on_tampering(self) -> None:
        # 1. Wrong ledger revision
        _, code = self.vc.verify_candidate(
            REPO_ROOT,
            ledger_ref=self.vc.CANDIDATE_BASE_SHA,
            verify_git=False,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)

        # 2. Gate flipped OPEN -> PASS
        tampered_gate = self.dossier.replace("| OPEN |", "| PASS |", 1)
        _, code = self.vc.verify_candidate(
            REPO_ROOT,
            ledger=self.ledger,
            evidence_text=tampered_gate,
            verify_git=False,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)

        # 3. Decision flipped HOLD -> GO
        tampered_decision = self.dossier.replace("**`HOLD`**", "**`GO`**", 1)
        _, code = self.vc.verify_candidate(
            REPO_ROOT,
            ledger=self.ledger,
            evidence_text=tampered_decision,
            verify_git=False,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)

        # 4. publication_authorized flipped true
        tampered_plan = copy.deepcopy(self.plan)
        tampered_plan["publication_authorized"] = True
        _, code = self.vc.verify_candidate(
            REPO_ROOT,
            plan=tampered_plan,
            ledger=self.ledger,
            verify_git=False,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)

        # 5. Personal path injected into dossier
        leaked = self.dossier + f"\n{SL}Users{SL}alice{SL}repo\n"
        _, code = self.vc.verify_candidate(
            REPO_ROOT,
            ledger=self.ledger,
            evidence_text=leaked,
            verify_git=False,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)

    def test_feature_progress_check_and_allowed_diff_only(self) -> None:
        fp_path = REPO_ROOT / "docs/v0.1.0/feature_progress.py"
        spec = importlib.util.spec_from_file_location("fp_helium_rev", fp_path)
        assert spec is not None and spec.loader is not None
        fp = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fp)
        # Verify FEATURES.md byte-exact against the candidate's pinned ledger snapshot
        # (origin/v0.1.0/ledger advances on submit/hold).
        fp.LEDGER = self.vc.LEDGER_SHA
        actual_features = (REPO_ROOT / "docs/v0.1.0/FEATURES.md").read_text(encoding="utf-8")
        self.assertEqual(actual_features, fp.render(), "FEATURES.md does not match feature_progress.py at LEDGER_SHA")

        changed = subprocess.check_output(
            [
                "git",
                "-C",
                str(REPO_ROOT),
                "diff",
                "--name-only",
                self.vc.CANDIDATE_BASE_SHA,
                "HEAD",
            ],
            text=True,
        ).splitlines()
        allowed = (
            "bench/v010/q10/",
            "docs/v0.1.0/evidence/orders/Q10/",
            "docs/v0.1.0/HANDOFF.md",
            "docs/v0.1.0/FEATURES.md",
            "docs/v0.1.0/QUALIFICATION-BACKLOG.md",
            "docs/v0.1.0/feature-evidence.json",
        )
        for path in changed:
            self.assertTrue(
                any(path == a or (a.endswith("/") and path.startswith(a)) for a in allowed),
                f"disallowed file changed past candidate freeze: {path}",
            )


if __name__ == "__main__":
    unittest.main()
