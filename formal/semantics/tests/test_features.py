"""Executable H04 feature translations must be bound to the reviewed Slime source."""

import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from core_ast import parse
from core_interp import interpret
from h04_bridge import h04_mapping, load_h04_table
from h04_features import bindings, project, validate
from lean_bridge import ensure_oleans


class FeatureTests(unittest.TestCase):
    source = b"""pub fn main() {
    let mut total = 0i32
    let _unused = 1i32
    for i in 0usize..4usize {
        if i == 2usize { continue }
        total += i.to_i32()
    }
    assert total == 4i32
}
"""

    def test_every_feature_has_a_checked_translation(self):
        self.assertEqual(len(bindings()), 70)
        for key, item in bindings().items():
            with self.subTest(feature=key):
                validate(item)

    def test_changed_slime_needs_retranslation(self):
        row = "feature.lex_identifiers_keywords"
        item = project(row, self.source)
        self.assertEqual(interpret(parse(item.source))["value"], 0)
        with self.assertRaises(ValueError):
            project(row, self.source.replace(b"continue", b"break"))

    def test_shortened_inventory_cannot_look_complete(self):
        sample = Path(__file__).with_name("h04_table_sample.toml").read_text(encoding="utf-8")
        one = sample.rsplit("[[rows]]", 1)[0].replace("ownership_move_copy", "lex_identifiers_keywords")
        with TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "conformance/cases/sample.slime"
            source.parent.mkdir(parents=True)
            source.write_bytes(self.source)
            table = root / "table.toml"
            table.write_text(one, encoding="utf-8")
            mapping = root / "map.json"
            mapping.write_text(json.dumps({"schema": "core-slime-h04-map-v1", "mappings": {}}))
            rows, info = load_h04_table(table)
            result = h04_mapping(rows, info, mapping, [], root)
            self.assertEqual(len(result["checked_feature_sources"]), 1)
            self.assertFalse(result["complete"])

    def test_mutated_witness_must_trip_assertion(self):
        source = project("feature.lex_identifiers_keywords", self.source).source
        changed = source.replace("(eq i 2)", "(eq i 3)")
        self.assertNotEqual(source, changed)
        self.assertEqual(interpret(parse(changed))["trap"], "AssertFailed")

    def test_legality_checks_respond_to_fixed_inputs(self):
        for item in bindings().values():
            if item.repair:
                with self.subTest(item=item.reason):
                    self.assertEqual(interpret(parse(item.repair))["value"], 1)

    @patch("lean_bridge.subprocess.run")
    def test_stale_compilation_never_proves_a_new_rule(self, run):
        run.return_value.returncode = 0
        with TemporaryDirectory() as folder:
            for module in ("CoreSlime", "Eval"):
                (Path(folder) / f"{module}.olean").write_bytes(b"stale")
            ensure_oleans("lean", folder)
            self.assertEqual(run.call_count, 2)


if __name__ == "__main__":
    unittest.main()
