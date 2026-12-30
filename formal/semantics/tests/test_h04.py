"""The bridge must not certify malformed rows, even with a complete map."""

import json
from pathlib import Path
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

from h04_bridge import h04_mapping, load_h04_table


class TableAudit(unittest.TestCase):
    sample = (HERE / "h04_table_sample.toml").read_text(encoding="utf-8")

    def audit(self, source, targets=("core.move.assign",)):
        with tempfile.TemporaryDirectory() as root:
            table = Path(root) / "table.toml"
            table.write_text(source, encoding="utf-8")
            mapping = Path(root) / "map.json"
            mapping.write_text(json.dumps({
                "schema": "core-slime-h04-map-v1",
                "mappings": {
                    "feature.ownership_move_copy": targets,
                    "library.op.1": ["core.effect.clock"],
                },
            }), encoding="utf-8")
            rows, info = load_h04_table(table)
            features = json.loads((HERE.parent / "features.json").read_text(encoding="utf-8"))
            return h04_mapping(rows, info, mapping, features["rows"])

    def test_known_good_cells(self):
        self.assertTrue(self.audit(self.sample)["complete"])
        for status in ["refused:TRAP_14", "refused:E0409", "refused:E_ALLOC_IN_NO_ALLOC"]:
            self.assertTrue(self.audit(self.sample.replace("works", status))["complete"])

    def test_invalid_table_cannot_pass(self):
        for old, new in [
            ('"native", "wasm"', '"native"'),
            ('kind = "library"', 'kind = "typo"'),
            ('[rows.cells.jit]', '[rows.cells.other]'),
            ('program = "conformance/cases/sample.slime"', 'program = ""'),
            ('status = "works"', 'status = "refused:"'),
            ('status = "works"', 'status = "todo"'),
            ('status = "works"', 'status = 1'),
        ]:
            with self.subTest(old=old, new=new):
                result = self.audit(self.sample.replace(old, new, 1))
                self.assertFalse(result["complete"])
                self.assertEqual(result["status"], "invalid_table")
        duplicate = self.sample + "\n[[rows]]" + self.sample.split("[[rows]]")[-1]
        self.assertFalse(self.audit(duplicate)["complete"])

    def test_empty_targets_are_a_map_error(self):
        self.assertTrue(self.audit(self.sample, [])["map_errors"])


if __name__ == "__main__":
    unittest.main()
