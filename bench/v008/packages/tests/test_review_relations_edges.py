"""Independent public clients, including untouched output on validation errors."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class RelationsReview(unittest.TestCase):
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

    def test_left_major_fanout(self):
        self.case("outer_join", "pairs", [1,0,2,1,2,2,3,1,3,2,0,3,4,0],
                  "[-3i32,0i32,0i32,6i32], [0i32,0i32,3i32]",
                  "[0i32;3], [0i32;3]")

    def test_group_extremes(self):
        self.case("group_sum", "aggregate", [-7,-4294967296,3,4294967294],
                  "[-7i32,-7i32,3i32,3i32],[-2147483648i32,-2147483648i32,2147483647i32,2147483647i32]",
                  "[-7i32,3i32,2i32],[8i32;3]", kind="i64")

    def test_full_u32_horizon(self):
        self.case("range_join", "bounds", [0,1,0,4,0,4],
                  "[-2147483648i32,2147483647i32,2147483647i32],"
                  "[-2147483648i32,-1i32,0i32,2147483647i32],4294967295u32,0u32",
                  "[2i32],[1i32,1i32,0i32],1u32,1u32")

    def test_interior_and_boundary_gaps(self):
        self.case("nearest_fill", "fill", [-8,-8,-8,-8,7,7,7],
                  "[0i32,-8i32,0i32,0i32,0i32,7i32,0i32],[0u8,1u8,0u8,0u8,0u8,1u8,0u8]",
                  "[1i32;4],[1u8,0u8,1u8,2u8]", kind="i32")

    def test_stability_across_run_boundaries(self):
        self.case("column_order", "order", [4,1,3,0,2,5,6],
                  "[2i32,1i32,2i32,1i32,1i32,2i32,2i32],"
                  "[0i32,1i32,0i32,1i32,-3i32,0i32,0i32],mut work",
                  "[1i32;8],[1i32;8],mut work", setup="let mut work = [0usize;7]")

    def test_sparse_rectangle(self):
        self.case("pivot_count", "tabulate", [0,2,0,0,0,1],
                  "[1usize,0usize,0usize],[2usize,1usize,1usize],2usize,3usize",
                  "[0usize,1usize],[2usize,3usize],2usize,3usize")

    def test_empty_sparse_rows_and_repeats(self):
        self.case("csr_transpose", "transpose", [0,1,1,4,1,1,1,3],
                  "[0usize,0usize,3usize,3usize,4usize],[2usize,0usize,2usize,2usize],3usize",
                  "[0usize,2usize,1usize,3usize],[0usize;3],3usize")

    def test_near_u64_products_and_equal_remainders(self):
        self.case("fair_share", "allocate", [0,2147483648,2147483647],
                  "4294967295u32,[0u32,4294967295u32,4294967295u32]",
                  "9u32,[0u32;3]", kind="u32")

    def test_ranking_resets_and_gaps(self):
        self.case("partition_rank", "rank", [1,1,1,4,1,2,2],
                  "[-2i32,-2i32,-2i32,-2i32,0i32,0i32,0i32],"
                  "[1i32,1i32,1i32,5i32,-6i32,8i32,8i32]",
                  "[0i32,0i32,1i32,1i32],[1i32,1i32,5i32,3i32]")

    def test_query_on_coincident_endpoints(self):
        self.case("interval_depth", "depth", [2,2,2,2,1,0],
                  "[-3i32,-3i32,0i32,0i32],[0i32,0i32,1i32,5i32],"
                  "[-3i32,-1i32,0i32,0i32,1i32,5i32]",
                  "[0i32,4i32],[3i32,4i32],[1i32]")


if __name__ == "__main__":
    unittest.main()
