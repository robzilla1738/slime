"""A CRLF checkout must reproduce the committed trusted inventory byte for byte."""

import gzip
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
INVENTORY = "crates/slime-mir/src/trusted/inventory.tsv"


class InventoryCheckout(unittest.TestCase):
    def test_inventory_is_byte_stable_with_crlf_defaults(self):
        with tempfile.TemporaryDirectory(prefix="inventory checkout ") as temp:
            checkout = Path(temp)
            subprocess.run(
                [
                    "git", "-c", "core.autocrlf=true", "checkout-index",
                    f"--prefix={checkout.as_posix()}/", "--", INVENTORY, INVENTORY + ".gz",
                ],
                cwd=ROOT,
                check=True,
            )
            original = subprocess.check_output(["git", "show", ":" + INVENTORY], cwd=ROOT)
            self.assertTrue(original)
            self.assertEqual((checkout / INVENTORY).read_bytes(), original)
            self.assertEqual(gzip.decompress((checkout / (INVENTORY + ".gz")).read_bytes()), original)


if __name__ == "__main__":
    unittest.main()
