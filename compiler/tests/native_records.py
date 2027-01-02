"""Previously blocked library files, with exact suite sizes and VM/native agreement."""
from pathlib import Path
import unittest
import native_testing


class StandardRecords(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_records(self):
        for library in ("interner", "ring", "term", "ordered_map", "physics2d",
                        "str", "tar", "arrow", "msgpack", "ui"):
            with self.subTest(library=library):
                report = self.compare(Path("std") / (library + ".slime"))
                self.assertEqual([case[1] for case in report], [True] * (7 if library == "ui" else 1))


if __name__ == "__main__":
    unittest.main()
