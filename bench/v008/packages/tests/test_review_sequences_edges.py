"""Independent public clients, including untouched output on validation errors."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class SequencesReview(unittest.TestCase):
    def client(self, package, names, body):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            path = Path(tmp)
            (path / "slime.toml").write_text(f"""
[package]
name = "probe"
edition = "0.5"
version = "0.1.0"
[lib]
path = "client.slime"
[dependencies]
{package} = {{ path = "../packages/{package}", capabilities = [] }}
""")
            (path / "client.slime").write_text(f"""
use {package}.{{{names}}}
test "external" {{
    {body}
}}
""")
            run = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                 cwd=tmp, text=True, capture_output=True, timeout=20)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            result = json.loads(run.stdout)
            self.assertEqual((result["passed"], result["executed"]), (1, 1))

    def case(self, package, fn, values, good, bad, kind="usize", setup=""):
        literal = ",".join(f"{n}{kind}" for n in values)
        self.client(package, fn, f"""
    {setup}
    let mut dst = [89{kind}; {len(values)+1}]
    assert {fn}({bad},mut dst).is_err()
    for i in 0usize..dst.len() {{ assert dst[i] == 89{kind} }}
    assert {fn}({good},mut dst)? == {len(values)}usize
    let expected = [{literal},89{kind}]
    for i in 0usize..dst.len() {{ assert dst[i] == expected[i] }}
""")

    def test_periodic_block_with_duplicate_rotations(self):
        self.case("block_inverse", "restore", [255, 0, 255, 0],
                  "[255u8,255u8,0u8,0u8], 3usize, mut links",
                  "[255u8,255u8,0u8,0u8], 4usize, mut links", "u8",
                  "let mut links = [17usize;4]")

    def test_period_after_nested_failure(self):
        self.case("border_chain", "periods", [1,1,1,4,4,4,4,5],
                  '"aaabaaaa".as_bytes()', '[1u8;10]')

    def test_hamming_binary(self):
        self.case("byte_mismatch", "distances", [1,2,1],
                  "[0u8,255u8,255u8,0u8], [0u8,0u8]", "[2u8;6], [2u8;2]")

    def test_long_high_bit_run(self):
        self.case("byte_runs", "partition", [255, 513],
                  "[255u8;513]", "[255u8,0u8]")

    def test_repeated_demand_left_tie(self):
        self.client("cover_window", "locate", """
    let a = locate([9u8,0u8,255u8,0u8,255u8,0u8], [0u8,255u8,0u8])
    assert a.0 == 1usize && a.1 == 3usize
    let b = locate([0u8,255u8], [0u8,0u8])
    assert b.0 == 2usize && b.1 == 0usize
""")

    def test_starts_cannot_reuse_the_same_byte(self):
        self.case("gap_subsequence", "align", [0,5,1,6],
                  '"aabbaa".as_bytes(), "aaa".as_bytes(), mut work',
                  '"aaaaa".as_bytes(), "aaa".as_bytes(), mut work',
                  setup="let mut work = [48usize;3]")

    def test_prefix_after_long_overlap(self):
        self.case("prefix_match", "lengths", [8,2,1,0,3,3,2,1],
                  '"aaabaaaa".as_bytes()', '[0u8;10]')

    def test_suffix_order_tie_in_first_two_bytes(self):
        self.case("suffix_overlap", "adjacent", [0,1,2,3,4],
                  '"aaaaa".as_bytes(), [4usize,3usize,2usize,1usize,0usize], mut rank',
                  '"aaaaa".as_bytes(), [4usize,3usize,2usize,0usize,1usize], mut rank',
                  setup="let mut rank = [48usize;5]")

    def test_late_repeat_outside_current_span(self):
        self.client("unique_span", "longest", """
    let a = longest([0u8,255u8,255u8,0u8,1u8,2u8,255u8])
    assert a.0 == 2usize && a.1 == 4usize
""")

    def test_constant_cardinality_when_rotating_equal_bytes(self):
        self.case("window_cardinality", "distinct", [2,2,2,2],
                  "[0u8,0u8,255u8,0u8,0u8,255u8],3usize", "[0u8;6],0usize")


if __name__ == "__main__":
    unittest.main()
