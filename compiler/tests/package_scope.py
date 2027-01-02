"""Same-named child modules must remain private to their own package."""
from pathlib import Path
import unittest

import native_testing
import path_packages


class PackageModules(unittest.TestCase):
    setUp = path_packages.PathPackages.setUp
    library = path_packages.PathPackages.library
    compare = path_packages.PathPackages.compare

    def test_local_child(self):
        entry = self.library("local", """
            mod detail
            test "consumer" { assert detail.score() == 41i32 }
        """)
        (entry.parent / "detail.slime").write_text("pub fn score() -> i32 { 41i32 }")
        self.compare(entry)

    def test_parallel_packages(self):
        for name, score in [("north", 11), ("east", 13)]:
            entry = self.library(name, """
                mod detail
                use detail.score
                pub fn direct() -> i32 { detail.score() }
                pub fn via_use() -> i32 { score() }
            """.replace("direct", name + "_direct").replace("via_use", name + "_via_use"))
            (entry.parent / "detail.slime").write_text("pub fn score() -> i32 { " + str(score) + "i32 }")
        main = self.library("app", """
            mod detail
            use north.{north_direct, north_via_use}
            use east.{east_direct, east_via_use}
            test "consumer" {
                assert north_direct() == 11i32
                assert east_direct() == 13i32
                assert north_via_use() == 11i32
                assert east_via_use() == 13i32
                assert detail.score() == 41i32
            }
        """, """
north = { path = "../north", capabilities = [] }
east = { path = "../east", capabilities = [] }
""")
        (main.parent / "detail.slime").write_text("pub fn score() -> i32 { 41i32 }")
        self.compare(main)

    def test_shared_module_names_in_science(self):
        got = native_testing.NativeTesting.compare(self, Path("packages/edge_science/src/lib.slime"))
        self.assertEqual(len(got), 1)


if __name__ == "__main__":
    unittest.main()
