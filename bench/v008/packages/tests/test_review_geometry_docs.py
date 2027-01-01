"""Independent clients written using only the geometry package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "convex_hull": ("wrap", """
    let points = [0i16,0i16, 3i16,0i16, 6i16,0i16, 6i16,6i16, 0i16,0i16, 3i16,3i16]
    let mut ids = [99usize; 4]
    assert wrap(points, mut ids)? == 3usize
    assert ids[0usize] == 0usize && ids[1usize] == 2usize && ids[2usize] == 3usize
    """),
    "grid_ray": ("traverse", """
    let mut cells = [9i16; 8]
    assert traverse(0i16, 0i16, -3i16, 1i16, mut cells)? == 8usize
    assert cells[2usize] == -1i16 && cells[3usize] == 0i16
    assert cells[4usize] == -2i16 && cells[5usize] == 1i16
    assert cells[6usize] == -3i16 && cells[7usize] == 1i16
    """),
    "line_reduce": ("corners", """
    let mut keep = [9usize; 4]
    let points = [4i16,0i16, 3i16,0i16, 1i16,0i16, 2i16,0i16, 4i16,0i16, 4i16,1i16]
    assert corners(points, mut keep)? == 4usize
    assert keep[0usize] == 0usize && keep[1usize] == 2usize
    assert keep[2usize] == 4usize && keep[3usize] == 5usize
    """),
    "nearest_site": ("assign", """
    let mut ids = [7usize; 3]
    let sites = [-32767i16,-32767i16, 32767i16,32767i16]
    assert assign([0i16,0i16, 1i16,0i16, -32767i16,-32767i16], sites, mut ids)? == 3usize
    assert ids[0usize] == 0usize && ids[1usize] == 1usize && ids[2usize] == 0usize
    """),
    "pareto_front": ("front", """
    let mut ids = [0usize; 2]
    let costs = [0i16,0i16, -2i16,-1i16, -2i16,2i16, 1i16,-1i16, -2i16,-1i16]
    assert front(costs, mut ids)? == 2usize
    assert ids[0usize] == 1usize && ids[1usize] == 4usize
    """),
    "path_frechet": ("distance", """
    let mut row = [0u32; 3]
    let a = [-4i16,7i16, 0i16,7i16, 3i16,6i16]
    let b = [3i16,6i16, 0i16,7i16, -4i16,7i16]
    assert distance(a, b, mut row)? == 7u32
    assert distance(a, a, mut row)? == 0u32
    """),
    "point_polygon": ("classify", """
    let ring = [-6i16,-6i16, 5i16,-6i16, 5i16,5i16, 0i16,0i16, -6i16,5i16]
    assert classify(ring, -6i16, 1i16)? == 2u8
    assert classify(ring, 0i16, 1i16)? == 0u8
    assert classify(ring, 0i16, -1i16)? == 1u8
    """),
    "polygon_simple": ("simple", """
    assert simple([0i16,0i16, 1i16,0i16, 4i16,0i16, 2i16,4i16])?
    assert !simple([0i16,0i16, 6i16,0i16, 6i16,6i16, 1i16,0i16, 0i16,6i16])?
    assert !simple([0i16,0i16, 4i16,0i16, 3i16,0i16, 0i16,4i16])?
    """),
    "rectangle_union": ("area", """
    let all = [-32767i16,32767i16,-32767i16,32767i16, 1i16,1i16,0i16,1i16, -1i16,1i16,-1i16,1i16]
    assert area(all)? == 4294705156u64
    """),
    "segment_hits": ("contacts", """
    let mut ids = [4usize; 3]
    let path = [0i16,0i16, 2i16,0i16, 2i16,0i16, 2i16,3i16, 3i16,3i16]
    assert contacts(path, 2i16,0i16, 2i16,0i16, mut ids)? == 3usize
    assert ids[0usize] == 0usize && ids[1usize] == 1usize && ids[2usize] == 2usize
    """),
}


class GeometryDocs(unittest.TestCase):
    def test_external_clients(self):
        for name, (imports, body) in CASES.items():
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                path = Path(folder)
                (path / "src").mkdir()
                manifest = ['[package]', 'name = "edge_client"', 'version = "0.1.0"',
                            'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]',
                            f'{name} = {{ path = "{ROOT / "packages" / name}", capabilities = [] }}']
                (path / "slime.toml").write_text("\n".join(manifest) + "\n")
                source = f'use {name}.{{{imports}}}\n\ntest "edge" {{\n{body}\n}}\n'
                (path / "src/lib.slime").write_text(source)
                result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                         "test", path, "--offline", "--no-record", "--json"],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertEqual(json.loads(result.stdout)["passed"], 1)


if __name__ == "__main__":
    unittest.main()
