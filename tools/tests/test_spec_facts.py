#!/usr/bin/env python3
"""Passing and failing controls for tools/spec_facts.py contradiction checks."""
from __future__ import annotations

import shutil
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(ROOT / "tools"))
import spec_facts  # noqa: E402


class SpecFactsTest(unittest.TestCase):
    def test_live_repo_passes_contradiction_check(self) -> None:
        errors = spec_facts.run_check(ROOT)
        self.assertEqual(errors, [], f"expected zero spec fact contradictions, got: {errors}")

    def test_extracts_nonzero_core_counts_and_target_parity(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        self.assertEqual(facts["editions"]["canonical"], ["0.4", "0.5"])
        self.assertEqual(facts["editions"]["manifest_default"], "0.4")
        self.assertEqual(facts["editions"]["standalone_default"], "0.5")
        self.assertEqual(len(facts["targets"]), len(facts["syntax_target_ids"]))
        self.assertGreaterEqual(len(facts["keywords"]), 36)
        self.assertGreaterEqual(len(facts["stdlib_modules"]), 56)
        self.assertGreaterEqual(len(facts["packages"]), 38)
        self.assertGreaterEqual(len(facts["mcp_tools"]), 16)
        self.assertGreaterEqual(len(facts["diagnostics"]), 250)
        self.assertEqual(facts["abi"]["obligation_count"], 19)

    def _copy_minimal_spec_root(self, tmp: Path) -> Path:
        for rel in (
            "docs/spec",
            "docs/book",
            "skills/slime/SKILL.md",
        ):
            src = ROOT / rel
            dst = tmp / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            if src.is_dir():
                shutil.copytree(src, dst)
            else:
                shutil.copy2(src, dst)
        return tmp

    def test_detects_stale_prose_contradictions(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        with tempfile.TemporaryDirectory() as td:
            tmp = self._copy_minimal_spec_root(Path(td))
            ov = tmp / "docs/spec/00-overview.md"
            ov.write_text(
                ov.read_text(encoding="utf-8")
                + "\n# Bad (compiler 0.0.1)\nSlime has 12 reserved keywords and `9` capability-sandboxed packages and 3-tool `slime mcp`.\n",
                encoding="utf-8",
            )
            errs = spec_facts._check_prose_contradictions(tmp, facts)
            joined = "\n".join(errs)
            self.assertIn("stale compiler version `0.0.1`", joined)
            self.assertIn("stale keyword count `12`", joined)
            self.assertIn("stale package count `9`", joined)
            self.assertIn("stale MCP tool count `3`", joined)

    def test_detects_stale_inline_generated_block(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        with tempfile.TemporaryDirectory() as td:
            tmp = self._copy_minimal_spec_root(Path(td))
            skill = tmp / "skills/slime/SKILL.md"
            txt = skill.read_text(encoding="utf-8")
            mutated = txt.replace("Keywords (36):", "Keywords (34):", 1)
            self.assertNotEqual(txt, mutated)
            skill.write_text(mutated, encoding="utf-8")
            errs = spec_facts._apply_inline_blocks(tmp, spec_facts._render_inline_blocks(facts), write=False)
            self.assertTrue(any("skills/slime/SKILL.md" in e and "stale" in e for e in errs), errs)

    def test_detects_broken_rules_toml_references(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        bad_rules = {
            "rules": [
                {
                    "id": "SL-BAD-001",
                    "spec_anchors": ["00#does-not-exist", "08#999"],
                    "stability": "stable",
                    "core_slime": ["R99"],
                    "conformance_rows": ["feature.nonexistent"],
                    "diagnostics": ["E9999"],
                    "tests": ["tests/missing_file.rs", "crates/slime-syntax/src/token.rs"],
                    "summary": "bad test entry",
                }
            ]
        }
        errs = spec_facts._check_rules_toml(ROOT, facts, bad_rules)
        joined = "\n".join(errs)
        self.assertIn("unknown spec anchor `00#does-not-exist`", joined)
        self.assertIn("unknown spec anchor `08#999`", joined)
        self.assertIn("unknown Core Slime rule `R99`", joined)
        self.assertIn("unknown conformance row `feature.nonexistent`", joined)
        self.assertIn("unknown diagnostic `E9999`", joined)
        self.assertIn("missing test path `tests/missing_file.rs`", joined)
        self.assertIn("not a test or proof file", joined)
        self.assertIn("uncovered docs/spec heading", joined)

    def test_detects_dangling_rule_id_in_reference_docs(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        rules_data = spec_facts.tomllib.loads((ROOT / "docs/spec/rules.toml").read_text(encoding="utf-8"))
        with tempfile.TemporaryDirectory() as td:
            tmp = self._copy_minimal_spec_root(Path(td))
            ref = tmp / "docs/spec/reference/08-concurrency-model.md"
            ref.write_text(ref.read_text(encoding="utf-8") + "\nSee `SL-ZZZ-999`.\n", encoding="utf-8")
            errs = spec_facts._check_rules_toml(tmp, facts, rules_data)
            self.assertTrue(any("SL-ZZZ-999" in e and "dangling rule citation" in e for e in errs), errs)

    def test_trap_code_extractor_rejects_mir_interop_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            for rel in ("crates/slime-mir/src/types.rs", "crates/slime-interop/src/abi.rs"):
                dst = tmp / rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(ROOT / rel, dst)
            abi = tmp / "crates/slime-interop/src/abi.rs"
            text = abi.read_text(encoding="utf-8")
            mutated = text.replace("WorldConstraint = 17,", "", 1)
            self.assertNotEqual(text, mutated)
            abi.write_text(mutated, encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "TrapCode numeric mismatch"):
                spec_facts._extract_trap_codes(tmp)

    def test_cartridge_targets_match_parser_arms_and_target_md_honest(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        self.assertIn("windows-x86_64-msvc", facts["cartridge_targets"])
        targets_md = spec_facts._render_targets_md(facts)
        self.assertNotIn("CI-verified", targets_md)
        self.assertNotIn("hosted-CI", targets_md)
        self.assertIn("unverified-static", targets_md)
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            build_dst = tmp / "crates/slime-cli/src/commands/build/mod.rs"
            build_dst.parent.mkdir(parents=True, exist_ok=True)
            text = (ROOT / "crates/slime-cli/src/commands/build/mod.rs").read_text(encoding="utf-8")
            build_dst.write_text(text.replace('"rust" => BuildTarget::Rust,', '', 1), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "disagree with help text"):
                spec_facts._extract_cartridge_targets(tmp)

    def test_detects_stale_generated_file(self) -> None:
        facts = spec_facts.collect_facts(ROOT)
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            gen = tmp / "docs/spec/generated"
            gen.mkdir(parents=True)
            (gen / "facts.json").write_text("{}\n", encoding="utf-8")
            rules_data = spec_facts.tomllib.loads((ROOT / "docs/spec/rules.toml").read_text(encoding="utf-8"))
            expected = spec_facts._expected_generated_files(facts, rules_data)
            self.assertNotEqual((gen / "facts.json").read_text(encoding="utf-8"), expected["facts.json"])


if __name__ == "__main__":
    unittest.main()
