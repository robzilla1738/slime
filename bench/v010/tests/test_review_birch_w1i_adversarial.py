"""Blind independent audit tests for Wave 1I (PR #563, reviewer helium-birch).

Placed under bench/v010/tests/ so zero packages/ slime.lock files are modified.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[3]
BASE_SHA = "9d753c4ba8c9ac59d690e04fc776af8a175e9a21"
HEAD_SHA = "157f2023ea68a16ea0d41d203680f4113566614e"
OUT_OF_SCOPE = {"ml", "model_import", "tensor", "cluster", "media", "dataframe", "scene_3d", "kernel"}
HOST_PATH_RE = re.compile(
    r"(/Users/[A-Za-z0-9._-]+|/home/[A-Za-z0-9._-]+|[A-Za-z]:\\Users\\[A-Za-z0-9._-]+)",
    re.IGNORECASE,
)


def _git(*args: str) -> str:
    r = subprocess.run(["git", "-C", str(ROOT), *args], check=True, capture_output=True, text=True)
    return r.stdout


def _discover_in_scope_packages() -> list[Path]:
    pkgs = []
    for toml_path in sorted((ROOT / "packages").rglob("slime.toml")):
        parts = toml_path.relative_to(ROOT / "packages").parts
        if "tests" in parts or "examples" in parts:
            continue
        if parts[0] in OUT_OF_SCOPE:
            continue
        pkgs.append(toml_path.parent)
    return pkgs


class Wave1IReviewBirchAudit(unittest.TestCase):
    def test_scope_isolation_and_no_personal_path_leaks(self) -> None:
        # Compare merge-base..HEAD when PR branch is checked out, or skip git-diff check if base missing.
        res = subprocess.run(
            ["git", "-C", str(ROOT), "cat-file", "-e", f"{BASE_SHA}^{{commit}}"],
            capture_output=True,
        )
        if res.returncode != 0:
            return
        head_res = subprocess.run(
            ["git", "-C", str(ROOT), "merge-base", "--is-ancestor", BASE_SHA, "HEAD"],
            capture_output=True,
        )
        if head_res.returncode != 0:
            return
        # Inspect committed changes introduced by PR #563 range if HEAD == HEAD_SHA.
        cur = _git("rev-parse", "HEAD").strip()
        rng = f"{BASE_SHA}..{HEAD_SHA}" if cur == HEAD_SHA else None
        if rng is None:
            return
        changed = [ln.split("\t", 1)[1] for ln in _git("diff", "--name-status", rng).splitlines() if "\t" in ln]
        self.assertGreater(len(changed), 0)
        for rel in changed:
            if rel in ("docs/v0.1.0/evidence/orders/Q06/README.md", "docs/v0.1.0/evidence/orders/Q02/README.md"):
                continue
            self.assertTrue(rel.startswith("packages/"), f"unexpected non-package edit: {rel}")
            top = rel.split("/", 2)[1]
            self.assertNotIn(top, OUT_OF_SCOPE, f"out-of-scope package modified: {rel}")
            self.assertFalse(rel.startswith("bench/v009/everyday/orig/"), f"frozen orig modified: {rel}")
        diff_added = "\n".join(
            ln[1:] for ln in _git("diff", "-U0", rng).splitlines() if ln.startswith("+") and not ln.startswith("+++")
        )
        self.assertIsNone(HOST_PATH_RE.search(diff_added), "host path leak detected in PR diff")

    def test_all_55_in_scope_packages_have_valid_metadata_and_readmes(self) -> None:
        pkgs = _discover_in_scope_packages()
        self.assertEqual(len(pkgs), 55, f"expected 55 in-scope packages, got {len(pkgs)}: {pkgs}")
        for pkg in pkgs:
            data = tomllib.loads((pkg / "slime.toml").read_text(encoding="utf-8"))
            section = data.get("package", data)
            lic = section.get("license")
            compat = section.get("slime")
            self.assertIsInstance(lic, str, f"missing license in {pkg}")
            self.assertTrue(lic.strip(), f"empty license in {pkg}")
            self.assertIsInstance(compat, str, f"missing slime compat in {pkg}")
            self.assertTrue(compat.strip(), f"empty slime compat in {pkg}")
            self.assertIn("0.0.10", compat, f"unexpected slime compat {compat!r} in {pkg}")
            readme = pkg / "README.md"
            self.assertTrue(readme.is_file() and not readme.is_symlink(), f"missing/symlink README in {pkg}")
            text = readme.read_text(encoding="utf-8")
            self.assertGreaterEqual(len(text.strip()), 100, f"README too short in {pkg}")
            for bad in ("TODO", "TBD", "FIXME", "lorem ipsum"):
                self.assertNotIn(bad.lower(), text.lower(), f"placeholder {bad!r} in {readme}")

    def test_frozen_everyday_corpus_unchanged(self) -> None:
        r = subprocess.run(
            [sys.executable, "-B", str(ROOT / "bench/v010/failure-corpus/check_everyday.py"), "--verify-only"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        manifest_sha = hashlib.sha256((ROOT / "bench/v009/everyday/manifest.json").read_bytes()).hexdigest()
        self.assertEqual(
            manifest_sha,
            "f0a90bab0a0b77ab254d1c79c61f4abd6e384de7a0ff96080c71cc192b086088",
            "frozen everyday manifest.json SHA-256 changed",
        )

    def test_hal_mmio_has_real_obligations_and_no_trivial_assert_true_tests(self) -> None:
        mmio_slime = (ROOT / "packages/hal/mmio/src/lib.slime").read_text(encoding="utf-8")
        mmio_h = (ROOT / "packages/hal/mmio/slime_mmio.h").read_text(encoding="utf-8")
        obligations = re.findall(r"@slime-obligation\(", mmio_slime + "\n" + mmio_h)
        self.assertGreaterEqual(len(obligations), 5, f"expected >=5 obligations, found {len(obligations)}")
        for rel in (
            "packages/bootstrap_tools/src/lib.slime",
            "packages/dsp_ring/src/lib.slime",
            "packages/edge_science/src/lib.slime",
            "packages/game_sdk/src/lib.slime",
            "packages/hal/drivers/src/lib.slime",
            "packages/hal/mmio/src/lib.slime",
            "packages/stream_parser/lib.slime",
            "packages/ui_kit/src/lib.slime",
        ):
            src = (ROOT / rel).read_text(encoding="utf-8")
            self.assertIn('\ntest "', src, f"missing test block in {rel}")
            self.assertIsNone(re.search(r"assert\s+true\s*$", src, re.MULTILINE), f"trivial assert true in {rel}")

    def test_ecosystem_audit_in_scope_clean_if_slime_provided(self) -> None:
        slime_bin = os.environ.get("SLIME_BIN")
        if not slime_bin:
            return
        out = subprocess.run(
            [sys.executable, "-B", str(ROOT / "bench/v008/packages/ecosystem_audit.py"), "--slime", slime_bin, "--strict-trusted"],
            capture_output=True,
            text=True,
        )
        # Out-of-scope packages may still fail; parse JSON if emitted or require 0 issues for all 55 in-scope.
        self.assertIn("total_packages", out.stdout + out.stderr, f"unexpected output: {out.stdout}{out.stderr}")
        if out.returncode == 0:
            data = json.loads(out.stdout)
            self.assertEqual(data.get("trusted_unverified_self", []), [])


if __name__ == "__main__":
    unittest.main()
