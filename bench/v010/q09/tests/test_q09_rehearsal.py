"""Focused passing and negative-control tests for Q09 release rehearsal."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

Q09_DIR = pathlib.Path(__file__).resolve().parents[1]
REPO_ROOT = pathlib.Path(__file__).resolve().parents[4]
sys.path.insert(0, str(Q09_DIR))

import rehearse_release as rr  # noqa: E402


class Q09RehearsalTests(unittest.TestCase):
    def test_release_workflow_disabled_for_auto_publish(self) -> None:
        text = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        self.assertEqual(rr.check_release_workflow(text), [])

    def test_release_workflow_rejects_push_tags_and_missing_rehearsal_gate(self) -> None:
        text = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        with_push = text.replace(
            "  workflow_dispatch:\n",
            "  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:\n",
            1,
        )
        self.assertTrue(any("push" in e for e in rr.check_release_workflow(with_push)))

        for trigger in ("schedule", "release", "pull_request", "pull_request_target", "workflow_run", "repository_dispatch"):
            with_trig = text.replace("  workflow_dispatch:\n", f"  {trigger}:\n  workflow_dispatch:\n", 1)
            self.assertTrue(rr.check_release_workflow(with_trig), f"failed to reject {trigger}")

        inline_on = text.replace("on:\n  workflow_dispatch:", "on: [workflow_dispatch, push]", 1)
        self.assertTrue(rr.check_release_workflow(inline_on))

        without_default = text.replace("        default: true\n", "        default: false\n", 1)
        self.assertTrue(any("default to true" in e for e in rr.check_release_workflow(without_default)))

        without_draft = text.replace("--draft", "")
        self.assertTrue(any("--draft" in e for e in rr.check_release_workflow(without_draft)))

        # Moving `if: ${{ inputs.rehearsal == false }}` onto a different step must fail.
        moved_gate = text.replace("        if: ${{ inputs.rehearsal == false }}\n", "", 1).replace(
            "      - name: Verify kit checksums",
            "      - name: Decoy\n        if: ${{ inputs.rehearsal == false }}\n        run: echo ok\n      - name: Verify kit checksums",
            1,
        )
        self.assertTrue(any("step #" in e for e in rr.check_release_workflow(moved_gate)))

    def test_sha256sums_pass_and_tamper_control(self) -> None:
        with tempfile.TemporaryDirectory(prefix="q09-sha-") as td:
            root = pathlib.Path(td)
            outside = root / "outside.txt"
            outside.write_bytes(b"outside-secret")
            d = root / "stage"
            (d / "nested").mkdir(parents=True)
            art = d / "sample.tar.gz"
            art.write_bytes(b"slime-release-payload-bytes")
            sha = rr.write_sha256sums(d, [art.name])
            self.assertEqual(rr.verify_sha256sums(sha), [])

            art.write_bytes(b"slime-release-payload-bytet")
            errs = rr.verify_sha256sums(sha)
            self.assertEqual(len(errs), 1)
            self.assertIn("checksum mismatch", errs[0])

            # Path traversal, absolute path, and symlink must all be rejected.
            out_digest = rr.sha256_file(outside)
            for bad_name in ("nested/../../outside.txt", "../outside.txt", str(outside), "dir\\file"):
                sha.write_text(f"{out_digest}  {bad_name}\n", encoding="utf-8")
                self.assertTrue(rr.verify_sha256sums(sha), f"failed to reject {bad_name}")
            link = d / "link.txt"
            link.symlink_to(outside)
            sha.write_text(f"{out_digest}  link.txt\n", encoding="utf-8")
            self.assertTrue(any("symlink" in e for e in rr.verify_sha256sums(sha)))

    def test_evaluate_rehearsal_ok_enforces_native_warm_and_tests(self) -> None:
        base = {
            "workflow_check": {"ok": True},
            "version_check": {"ok": True},
            "packaging": {"toolchain_isolated_verify_ok": True, "sdk_kit": None},
            "signing": {
                "ephemeral_sign_verify_ok": True,
                "private_key_deleted": True,
                "negative_controls": {"a": True, "b": True, "c": True},
            },
            "offline_installs": {
                "examples_match": True,
                "wasm_bytes_match": True,
                "install_a": {"examples": {"ex1": {"passed": 1, "failed": 0}}},
                "install_b": {"examples": {"ex1": {"passed": 1, "failed": 0}}},
            },
            "upgrade_rollback": {
                "plan_exit": 0,
                "restore_exit": 0,
                "upgraded_to_011": True,
                "v010_test_passed": 1,
                "v011_test_passed": 1,
                "rollback_test_passed": 1,
                "rollback_files_exact_match": True,
                "rollback_lock_exact_match": True,
            },
            "reproducibility": {
                "build_graph_compare_roots_ok": True,
                "wasm_all_three_roots_match": True,
                "native_sha256_match": True,
                "warm_cache_under_5s": True,
            },
        }
        self.assertTrue(rr.evaluate_rehearsal_ok(base, run_kit=False))
        self.assertFalse(rr.evaluate_rehearsal_ok(base, run_kit=True))
        import copy
        for path, val in [
            (("reproducibility", "native_sha256_match"), False),
            (("reproducibility", "warm_cache_under_5s"), False),
            (("upgrade_rollback", "v010_test_passed"), 0),
            (("upgrade_rollback", "v011_test_passed"), 0),
            (("upgrade_rollback", "rollback_test_passed"), 0),
            (("upgrade_rollback", "plan_exit"), 1),
            (("offline_installs", "install_a", "examples", "ex1", "failed"), 1),
            (("packaging", "toolchain_isolated_verify_ok"), False),
        ]:
            mut = copy.deepcopy(base)
            cur = mut
            for k in path[:-1]:
                cur = cur[k]
            cur[path[-1]] = val
            self.assertFalse(rr.evaluate_rehearsal_ok(mut, run_kit=False), f"failed to reject {path}={val}")

    def test_ephemeral_signing_and_all_negative_controls(self) -> None:
        wf = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory(prefix="q09-sign-") as td:
            stage = pathlib.Path(td)
            arch = stage / "slime-0.0.10-test.tar.gz"
            arch.write_bytes(b"immutable-candidate-archive")
            rr.write_sha256sums(stage, [arch.name])
            rr.run_cmd([
                sys.executable, "-B", str(REPO_ROOT / "tools/redteam/sign_release.py"), "manifest",
                "--tag", "v0.0.10-rehearsal",
                "--out", str(stage / "release-manifest.json"),
                str(stage / arch.name),
                str(stage / "SHA256SUMS"),
            ], cwd=REPO_ROOT)
            res = rr.exercise_signing_and_tamper_controls(REPO_ROOT, stage, "v0.0.10-rehearsal", wf, arch.name)
            self.assertTrue(res["ephemeral_sign_verify_ok"])
            self.assertTrue(res["private_key_deleted"])
            self.assertTrue(all(res["negative_controls"].values()), res["negative_controls"])

    def test_dependency_and_license_inventory_complete(self) -> None:
        inv = rr.build_dependency_license_inventory(REPO_ROOT)
        # Q06 added twelve numerical libraries after the 161-manifest wire batch.
        discovered = sorted(
            m.parent.relative_to(REPO_ROOT).as_posix()
            for m in (REPO_ROOT / "packages").rglob("slime.toml")
            if "/tests/" not in m.relative_to(REPO_ROOT).as_posix()
        )
        self.assertGreater(inv["rust_crates"]["count"], 50)
        self.assertEqual(len(discovered), 308)
        self.assertEqual(inv["slime_packages"]["count"], len(discovered))
        self.assertEqual(inv["slime_packages"]["missing_license_count"], 0)

    def test_all_workspace_members_declare_license(self) -> None:
        import tomllib

        root_manifest = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        missing: list[str] = []
        for member in root_manifest["workspace"]["members"]:
            manifest_path = REPO_ROOT / member / "Cargo.toml"
            pkg = tomllib.loads(manifest_path.read_text(encoding="utf-8")).get("package", {})
            if "license" not in pkg and "license-file" not in pkg:
                missing.append(f"{member}/Cargo.toml")
        self.assertEqual(missing, [], f"workspace members missing license: {missing}")


if __name__ == "__main__":
    unittest.main()
