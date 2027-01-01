"""Independent graph clients using disconnected components and dirty scratch."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]


def graph(edges, undirected=False):
    matrix = [0] * 49
    for u, v, weight in edges:
        matrix[u * 7 + v] = weight
        if undirected:
            matrix[v * 7 + u] = weight
    return "    let g = [" + ", ".join(f"{n}u8" for n in matrix) + "]\n"


def expect(vector, values):
    return "".join(
        f"    assert {vector}[{i}usize] == {value}usize\n"
        for i, value in enumerate(values)
    )


# One source leads into two cycles with a one-way connection.
DAG = [(1, 3, 255), (3, 2, 1), (3, 5, 1), (5, 4, 1), (4, 6, 1), (1, 6, 8)]
CYCLES = graph(DAG[:-1] + [(2, 1, 1), (4, 5, 1), (6, 6, 255)])
# Two triangles share one vertex. The leaf has a maximum-weight bridge.
BOW = graph([(1, 2, 255), (2, 3, 254), (3, 1, 253), (3, 4, 1),
             (4, 5, 2), (3, 5, 3), (4, 6, 255)], undirected=True)

SLOTS = """
    let mut out = [99usize; 8]
    let mut work = [99usize; 35]
"""
MATRIX = "    let mut out = [99u8; 50]\n"

CASES = {
    "hop_distance": ("distances", CYCLES + SLOTS + """
    assert distances(g, 7usize, 1usize, mut out, mut work)? == 6usize
    """ + expect("out", [7, 0, 2, 1, 3, 2, 4]) + """
    assert distances(g, 7usize, 6usize, mut out, mut work)? == 1usize
    """ + expect("out", [7, 7, 7, 7, 7, 7, 0])),
    "transitive_closure": ("close_paths", CYCLES + MATRIX + """
    assert close_paths(g, 7usize, mut out)? == 26usize
    assert out[0usize] == 1u8 && out[13usize] == 1u8
    assert out[29usize] == 0u8 && out[48usize] == 1u8
    """),
    "graph_square": ("two_hops", CYCLES + MATRIX + """
    assert two_hops(g, 7usize, mut out)? == 13usize
    assert out[0usize] == 0u8 && out[48usize] == 0u8
    assert out[12usize] == 1u8 && out[11usize] == 0u8
    """),
    "strong_components": ("components", CYCLES + SLOTS + """
    assert components(g, 7usize, mut out, mut work)? == 4usize
    """ + expect("out", [0, 1, 1, 1, 4, 4, 6])),
    "dag_schedule": ("levels", CYCLES.replace("let g", "let bad") + graph(DAG) + SLOTS + """
    assert levels(bad, 7usize, mut out, mut work).is_err()
    assert levels(g, 7usize, mut out, mut work)? == 5usize
    """ + expect("out", [0, 0, 2, 1, 3, 2, 4])),
    "bipartite_graph": ("color", BOW + """
    let mut out = [99u8; 7]
    let mut work = [99usize; 7]
    assert color(g, 7usize, mut out, mut work)? == false
    assert color([0u8; 49], 7usize, mut out, mut work)?
    for i in 0usize..7usize { assert out[i] == 1u8 || out[i] == 2u8 }
    """),
    "spanning_forest": ("forest", BOW + SLOTS + """
    assert forest(g, 7usize, mut out, mut work)? == 2usize
    """ + expect("out", [0, 1, 3, 1, 3, 4, 4])),
    "triangle_count": ("incidence", BOW + """
    let mut out = [99usize; 7]
    assert incidence(g, 7usize, mut out)? == 2usize
    """ + expect("out", [0, 1, 1, 2, 1, 1, 0])),
    "core_numbers": ("decompose", BOW + SLOTS + """
    assert decompose(g, 7usize, mut out, mut work)? == 2usize
    assert work[0usize] == 0usize && work[1usize] == 6usize
    """ + expect("out", [0, 2, 2, 2, 2, 2, 1])),
    "cut_vertices": ("articulations", BOW + SLOTS + """
    assert articulations(g, 7usize, mut out, mut work)? == 2usize
    """ + expect("out", [3, 4])),
}


class GraphEdgeConsumers(unittest.TestCase):
    def test_public_packages(self):
        exe = "slime.exe" if os.name == "nt" else "slime"
        slime = Path(os.environ.get("SLIME_BIN", ROOT / "target/release" / exe)).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            deps = "".join(
                f'{name} = {{ path = "{(ROOT / "packages" / name).as_posix()}" }}\n'
                for name in CASES
            )
            (root / "slime.toml").write_text(
                '[package]\nname = "probe"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[lib]\npath = "src/lib.slime"\n[dependencies]\n' + deps
            )
            imports = "".join(f"use {name}.{{{api}}}\n" for name, (api, _) in CASES.items())
            tests = "".join(f'test "{name}" {{{body}}}\n' for name, (_, body) in CASES.items())
            (root / "src/lib.slime").write_text(imports + tests)
            result = subprocess.run(
                [slime, "test", ".", "--offline", "--no-record"], cwd=root,
                capture_output=True, text=True, timeout=90,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("10 passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
