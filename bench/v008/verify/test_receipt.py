"""Reject partial, mismatched and reordered selection evidence."""
import json
from pathlib import Path
import tempfile
import unittest

import receipt


class Evidence(unittest.TestCase):
    def test_history(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "selection.jsonl"
            rows = [{"i": n, "hash": "a"*64} for n in range(3)]
            stats = dict(edits=2, matched=3, seed=8401, compiler="binary")

            def check(data):
                path.write_text("".join(json.dumps(item) + "\n" for item in data))
                receipt.history(path, 2, 8401, "binary")

            check(rows + [stats])
            for altered in (rows, rows[::-1] + [stats], rows + [stats, stats],
                            rows + [dict(stats, matched=2)], rows + [dict(stats, compiler="other")]):
                with self.assertRaises(ValueError):
                    check(altered)

    def test_content_and_duplicate_fields(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            file = folder / "facts.json"
            file.write_text('{"compiler":1}')
            before = receipt.manifests(folder)
            file.write_text('{"compiler":2,"compiler":1}')
            self.assertNotEqual(before, receipt.manifests(folder))
            with self.assertRaises(ValueError):
                receipt.read(file)


if __name__ == "__main__":
    unittest.main()
