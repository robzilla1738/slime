"""Independently reconcile package identities across manifests, reference and offline manual."""

import json
from pathlib import Path
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[4]
REFERENCE = "docs/spec/generated/stdlib-and-packages.md"


class InventoryDocs(unittest.TestCase):
    def test_identity_and_edition(self):
        names = {}
        nested = set()
        expected = {}
        for file in (ROOT / "packages").rglob("slime.toml"):
            relative = file.relative_to(ROOT)
            if "tests" in relative.parts:
                continue
            if len(relative.parts) > 3:
                nested.add(relative.parent.as_posix())
                continue
            pkg = tomllib.loads(file.read_text())["package"]
            edition = pkg.get("edition", "<omitted>")
            effective = "0.4" if edition in ("<omitted>", "2026") else edition
            entry = (pkg["name"], pkg["version"], edition, effective)
            expected[relative.as_posix()] = entry
            self.assertNotIn(pkg["name"], names)
            names[pkg["name"]] = entry
        self.assertEqual(len(expected), 300)
        self.assertEqual(nested, {
            "packages/dataframe/examples/orders_pkg",
            "packages/dataframe/examples/orders_service",
            "packages/dataframe/examples/pyhost_lib",
            "packages/hal/core", "packages/hal/drivers", "packages/hal/mmio",
            "packages/hal/sim", "packages/kernel/core",
        })
        rows = json.loads((ROOT / "docs/spec/generated/facts.json").read_text())["packages"]
        self.assertCountEqual(
            [(p["manifest"], (p["name"], p["version"], p["raw_edition"],
                              p["effective_edition"])) for p in rows],
            expected.items(),
        )
        reference = (ROOT / REFERENCE).read_text()
        packages = reference.split("## Repository Packages", 1)[1].split("## ", 1)[0]
        self.assertCountEqual(
            [tuple(cell.strip(" `") for cell in line.split("|")[1:5])
             for line in packages.splitlines() if line.startswith("| `")],
            names.values(),
        )
        manual = (ROOT / "docs/book/offline-help.html").read_text()
        docs, _ = json.JSONDecoder().raw_decode(manual.split("const DOCS = ", 1)[1])
        self.assertEqual([doc["body"] for doc in docs if doc["path"] == REFERENCE], [reference])


if __name__ == "__main__":
    unittest.main()
