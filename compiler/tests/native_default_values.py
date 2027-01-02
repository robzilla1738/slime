"""Exercise active schema construction, including a successful JSON decode."""
from pathlib import Path
import unittest
import native_testing


class Values(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_variants(self):
        self.compare("""
            @copy
            enum Choice { Count(i32), Idle, Pair(i32, bool) }
            test "default variant identity" {
                let mut units = 0i32
                let mut total = 0i32
                comptime for v in Choice.variants {
                    if v.make_unit().is_some() { units += 1i32 }
                    let Some(x) = v.make_default() else { assert false; return }
                    match x {
                        .Count(n) => { assert n == 0i32; total += 1i32 },
                        .Idle => { total += 2i32 },
                        .Pair(n, b) => { assert n == 0i32 && !b; total += 4i32 },
                    }
                }
                assert units == 1i32 && total == 7i32
            }
        """)

    def test_shape(self):
        self.compare("""
            @copy
            enum State { Count(i32), Idle }
            struct Page { counts: [i32; 3], item: (State, bool) }
            struct Shelf { page: Page }
            test "array and nested unit" {
                comptime for entry in Shelf.fields {
                    let Some(p) = entry.make_default.<Page>() else { assert false; return }
                    assert p.counts.len() == 3usize && p.counts[2usize] == 0i32
                    assert p.item.0 == State.Idle && !p.item.1
                }
            }
        """)

    def test_construct_serde_record(self):
        source = Path("std/serde.slime").read_text()
        report = self.compare(source + r"""
            test "construct the destination" {
                let input = "{\"active\":true,\"label\":\"zeta\",\"id\":-17}"
                let Ok(row) = try_json_decode.<SerdeRow>(input) else { assert false; return }
                assert row.active && row.id == -17i32 && row.label == "zeta"
            }
        """)
        self.assertEqual([row[1] for row in report], [True, True])


if __name__ == "__main__":
    unittest.main()
