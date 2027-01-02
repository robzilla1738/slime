"""Independent geometry clients for extremes, contacts, degeneracies and bounds."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class GeometryReview(unittest.TestCase):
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

    def test_extreme_hull_duplicates(self):
        self.client("convex_hull", "wrap", """
    let p = [32767i16,32767i16, 0i16,-32768i16, -32768i16,-32768i16,
             32767i16,-32768i16, -32768i16,32767i16, -32768i16,-32768i16]
    let mut ids = [99usize;5]
    assert wrap(p, mut ids)? == 4usize
    assert ids == [2usize,3usize,0usize,4usize,99usize]
""")

    def test_corner_only_and_partial_pair(self):
        self.client("grid_ray", "traverse", """
    let mut data = [89i16;7]
    assert traverse(-2i16,2i16, 0i16,0i16, mut data)? == 6usize
    assert data == [-2i16,2i16, -1i16,1i16, 0i16,0i16, 89i16]
    assert traverse(0i16,0i16, 0i16,5i16, mut data).is_err()
    assert data == [0i16,0i16, 0i16,1i16, 0i16,2i16, 89i16]
""")

    def test_reversal_after_duplicate(self):
        self.client("line_reduce", "corners", """
    let p = [-32768i16,7i16, -32768i16,7i16, 0i16,7i16, 32767i16,7i16, -5i16,7i16, -8i16,7i16]
    let mut ids = [19usize;3]
    assert corners(p, mut ids)? == 3usize
    assert ids[1usize] == 3usize && ids[2usize] == 5usize
""")

    def test_distance_exceeds_unsigned_word(self):
        self.client("nearest_site", "assign", """
    let mut ids = [44usize;2]
    let sites = [-32768i16,-32768i16, 0i16,0i16, 0i16,0i16]
    assert assign([1i16], sites, mut ids).is_err()
    assert ids == [44usize,44usize]
    assert assign([32767i16,32767i16, -16384i16,-16384i16], sites, mut ids)? == 2usize
    assert ids == [1usize,0usize]
""")

    def test_frontier_equal_costs(self):
        self.client("pareto_front", "front", """
    let p = [0i16,1i16, -1i16,2i16, 0i16,1i16, 1i16,1i16, -1i16,3i16]
    let mut ids = [19usize;3]
    assert front(p, mut ids)? == 3usize
    assert ids == [0usize,1usize,2usize]
""")

    def test_opposite_traversals(self):
        self.client("path_frechet", "distance", """
    let p = [-32768i16,0i16, 32767i16,0i16]
    let q = [32767i16,0i16, -32768i16,0i16]
    let mut row = [88u32;2]
    assert distance(p,q,mut row)? == 65535u32
    assert distance(p,p,mut row)? == 0u32
""")

    def test_implicit_closing_edge(self):
        self.client("point_polygon", "classify", """
    let ring = [-32768i16,-32768i16, 32767i16,-32768i16, 32767i16,32767i16]
    assert classify(ring, 0i16,0i16)? == 2u8
    assert classify(ring, 1i16,0i16)? == 1u8
    assert classify(ring, 0i16,1i16)? == 0u8
""")

    def test_nonadjacent_vertex_contact(self):
        self.client("polygon_simple", "simple", """
    assert !simple([0i16,0i16, 6i16,0i16, 6i16,6i16, 3i16,0i16, 0i16,6i16])?
    assert simple([0i16,0i16, 3i16,0i16, 6i16,0i16, 6i16,6i16, 0i16,6i16])?
""")

    def test_extreme_nested_boxes(self):
        self.client("rectangle_union", "area", """
    let boxes = [-32768i16,32767i16,-32768i16,32767i16, -10i16,10i16,-10i16,10i16]
    assert area(boxes)? == 4294836225u64
    assert area([2i16,1i16,4i16,4i16]).is_err()
""")

    def test_point_query_and_collapsed_edge(self):
        self.client("segment_hits", "contacts", """
    let p = [1i16,1i16, 3i16,3i16, 3i16,3i16, 5i16,5i16, 9i16,9i16]
    let mut ids = [44usize;3]
    assert contacts(p, 3i16,3i16, 3i16,3i16, mut ids)? == 3usize
    assert ids == [0usize,1usize,2usize]
""")


if __name__ == "__main__":
    unittest.main()
