#!/usr/bin/env python3
"""Unit tests for P08 target descriptor emitter, build graph, and repro verifier."""

import json
import pathlib
import sys
import tempfile
import unittest

DIST_DIR = pathlib.Path(__file__).resolve().parent
REPO_ROOT = DIST_DIR.parents[1]
sys.path.insert(0, str(DIST_DIR))

import build_graph  # noqa: E402
import target_descriptors  # noqa: E402


class P08DistTests(unittest.TestCase):
    def setUp(self) -> None:
        self.rs_path = REPO_ROOT / "crates/slime-llvm/src/targets/mod.rs"
        self.manifest = target_descriptors.load_descriptors_from_rust(self.rs_path)
        self.matrix_path = REPO_ROOT / "docs/v0.1.0/evidence/orders/P08/target-matrix.json"

    def test_manifest_is_valid_and_matches_committed_matrix(self) -> None:
        self.assertEqual(target_descriptors.validate_manifest(self.manifest), [])
        self.assertGreaterEqual(len(self.manifest["targets"]), 29)
        if self.matrix_path.is_file():
            committed = json.loads(self.matrix_path.read_text(encoding="utf-8"))
            self.assertEqual(committed, self.manifest)

    def test_manifest_validator_catches_xtensa_and_usize_drift(self) -> None:
        bad = json.loads(json.dumps(self.manifest))
        for t in bad["targets"]:
            if t["id"] == "xtensa-esp32-none-elf":
                t["tier"] = "tier1"
            if t["id"] == "wasm32-browser":
                t["usize_rule"]["width_bits"] = 64
        errs = target_descriptors.validate_manifest(bad)
        self.assertTrue(any("xtensa must stay tier=planned" in e for e in errs))
        self.assertTrue(any("expected W32 usize rule" in e for e in errs))

        leaked_win = json.loads(json.dumps(self.manifest))
        leaked_win["targets"][0]["sdk_hint"] = r"C:\Users\alice\sdk"
        win_errs = target_descriptors.validate_manifest(leaked_win)
        self.assertTrue(any("C:\\Users\\" in e for e in win_errs))

    def test_repro_check_and_signing_variance_separation(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            a = root / "app-a"
            b = root / "app-b"
            c = root / "app-leaked"
            s = root / "app-signed"
            a.write_bytes(b"\x7fELF clean unsigned payload")
            b.write_bytes(b"\x7fELF clean unsigned payload")
            c.write_bytes(b"\x7fELF /private/tmp/slime_native_99/shim.c")
            s.write_bytes(b"\x7fELF clean unsigned payload + signature blob")

            ok = target_descriptors.check_repro(a, b, ["builder-box"])
            self.assertTrue(ok["ok"])
            self.assertEqual(ok["sha256_a"], ok["sha256_b"])

            leaked = target_descriptors.check_repro(c, c, [])
            self.assertFalse(leaked["ok"])
            self.assertIn("/tmp/", leaked["leaks_a"])

            diff = target_descriptors.check_repro(a, s, [])
            self.assertFalse(diff["ok"])

            var = target_descriptors.record_signing_variance(a, s, "macos", "project-owner", "Developer ID")
            self.assertTrue(var["signing_variance"]["signed"])
            self.assertEqual(var["unsigned_payload"]["sha256"], ok["sha256_a"])
            self.assertNotEqual(var["signing_variance"]["signed_sha256"], ok["sha256_a"])

    def test_build_graph_rejects_non_additive_cycles_and_absolute_paths(self) -> None:
        index = {}
        for t in self.manifest["targets"]:
            index[t["id"]] = t
            index[t["triple"]] = t
            for alias in t["aliases"]:
                index[alias] = t
        d = "b" * 64
        graph = {
            "schema_version": 1,
            "workspace_name": "p08-demo",
            "features": {"base": {"enables": []}, "http": {"enables": ["base"]}},
            "nodes": [
                {
                    "id": "libfoo",
                    "kind": "foreign_lib",
                    "rel_path": "vendor/foo",
                    "input_sha256": d,
                    "deps": [],
                    "enabled_features": [],
                    "targets": ["linux-x86_64-gnu", "wasm32-browser"],
                    "link_mode": "static",
                    "profile": "release",
                },
                {
                    "id": "svc",
                    "kind": "package",
                    "rel_path": "apps/svc",
                    "input_sha256": d,
                    "deps": ["libfoo"],
                    "enabled_features": ["http"],
                    "targets": ["linux-x86_64-gnu", "wasm32-browser"],
                    "link_mode": "static",
                    "profile": "release",
                },
            ],
        }
        d1 = build_graph.compute_graph_digest(graph, index, "c-v1")
        d2 = build_graph.compute_graph_digest(graph, index, "c-v1")
        self.assertEqual(d1, d2)

        bad_feat = json.loads(json.dumps(graph))
        bad_feat["features"]["no-default-features"] = {"enables": []}
        with self.assertRaisesRegex(ValueError, "additive-only"):
            build_graph.validate_graph(bad_feat, index)

        bad_case_feat = json.loads(json.dumps(graph))
        bad_case_feat["features"]["Disable-tls"] = {"enables": []}
        with self.assertRaisesRegex(ValueError, "additive-only"):
            build_graph.validate_graph(bad_case_feat, index)

        bad_mac_static = json.loads(json.dumps(graph))
        bad_mac_static["nodes"][1]["targets"] = ["arm64-apple-darwin"]
        bad_mac_static["nodes"][1]["link_mode"] = "static"
        with self.assertRaisesRegex(ValueError, "P08_STATIC_LINK_UNSUPPORTED"):
            build_graph.validate_graph(bad_mac_static, index)

        bad_thumb_dyn = json.loads(json.dumps(graph))
        bad_thumb_dyn["nodes"][1]["targets"] = ["thumbv7em-none-eabihf"]
        bad_thumb_dyn["nodes"][1]["link_mode"] = "dynamic"
        with self.assertRaisesRegex(ValueError, "P08_DYNAMIC_LINK_UNSUPPORTED"):
            build_graph.validate_graph(bad_thumb_dyn, index)

        alias_a = json.loads(json.dumps(graph))
        alias_a["nodes"][1]["targets"] = ["web"]
        alias_b = json.loads(json.dumps(graph))
        alias_b["nodes"][1]["targets"] = ["wasm32-unknown-unknown"]
        self.assertEqual(
            build_graph.compute_graph_digest(alias_a, index, "c-v1"),
            build_graph.compute_graph_digest(alias_b, index, "c-v1"),
        )

        bad_cycle = json.loads(json.dumps(graph))
        bad_cycle["nodes"][0]["deps"] = ["svc"]
        with self.assertRaisesRegex(ValueError, "cycle"):
            build_graph.validate_graph(bad_cycle, index)

        bad_path = json.loads(json.dumps(graph))
        bad_path["nodes"][1]["rel_path"] = "/abs/path"
        with self.assertRaisesRegex(ValueError, "absolute path"):
            build_graph.validate_graph(bad_path, index)

        bad_target = json.loads(json.dumps(graph))
        bad_target["nodes"][1]["targets"] = ["xtensa-esp32-none-elf"]
        with self.assertRaisesRegex(ValueError, "planned"):
            build_graph.validate_graph(bad_target, index)

    def test_compare_roots_matches_across_different_directories(self) -> None:
        with tempfile.TemporaryDirectory() as td1, tempfile.TemporaryDirectory() as td2:
            r1 = pathlib.Path(td1) / "checkout-alpha"
            r2 = pathlib.Path(td2) / "checkout-beta"
            for r in (r1, r2):
                (r / "src").mkdir(parents=True)
                (r / "src/main.slime").write_text("fn main() -> i32 { 0 }\n", encoding="utf-8")
            self.assertEqual(
                build_graph.hash_workspace_root(r1, "src"),
                build_graph.hash_workspace_root(r2, "src"),
            )


if __name__ == "__main__":
    unittest.main()
