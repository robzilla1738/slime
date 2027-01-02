"""One external Slime client written against the ten graph READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]


def matrix(n, edges, symmetric=False):
    data = [0] * (n * n)
    for a, b, weight in edges:
        data[a * n + b] = weight
        if symmetric:
            data[b * n + a] = weight
    return "[" + ", ".join(f"{v}u8" for v in data) + "]"


DIRECTED = matrix(6, [(0, 2, 1), (2, 0, 3), (2, 1, 255), (1, 4, 7), (4, 3, 1),
                      (3, 4, 2), (5, 5, 255)])
# Triangles 012 and 034 share a hub. Vertex 3 has a pendant, 6 is isolated.
BOW = matrix(7, [(0, 1, 3), (0, 2, 5), (1, 2, 4), (0, 3, 250), (0, 4, 1),
                 (3, 4, 2), (3, 5, 255)], symmetric=True)
CLIENT = """
use hop_distance.{distances}
use transitive_closure.{close_paths}
use graph_square.{two_hops}
use strong_components.{components}
use bipartite_graph.{color}
use dag_schedule.{levels}
use spanning_forest.{forest}
use triangle_count.{incidence}
use core_numbers.{decompose}
use cut_vertices.{articulations}

test "nonzero origin and unreachable self-loop" {
    let mut dst = [99usize; 7]
    let mut scratch = [99usize; 6]
    assert distances(DIRECTED, 6usize, 2usize, mut dst, mut scratch)? == 5usize
    let expect = [1usize, 1usize, 0usize, 3usize, 2usize, 6usize, 99usize]
    for i in 0usize..7usize { assert dst[i] == expect[i] }
    assert distances(DIRECTED, 6usize, 6usize, mut dst, mut scratch).is_err()
}

test "one-way links between cycles" {
    let mut dst = [99u8; 37]
    assert close_paths(DIRECTED, 6usize, mut dst)? == 18usize
    let expect = CLOSURE
    for i in 0usize..36usize { assert dst[i] == expect[i] }
    assert dst[36usize] == 99u8
}

test "square excludes self-loop and three-step route" {
    let mut dst = [99u8; 36]
    assert two_hops(DIRECTED, 6usize, mut dst)? == 9usize
    let expect = SQUARE
    for i in 0usize..36usize { assert dst[i] == expect[i] }
}

test "canonical labels despite reverse traversal" {
    let mut dst = [99usize; 6]
    let mut scratch = [99usize; 6]
    assert components(DIRECTED, 6usize, mut dst, mut scratch)? == 4usize
    let expect = [0usize, 1usize, 0usize, 3usize, 3usize, 5usize]
    for i in 0usize..6usize { assert dst[i] == expect[i] }
}

test "odd cycle beyond an isolated root and reusable colors" {
    let mut dst = [99u8; 4]
    let mut scratch = [99usize; 4]
    assert !color(ODD, 4usize, mut dst, mut scratch)?
    assert color(PATH_GRAPH, 4usize, mut dst, mut scratch)?
    for i in 0usize..4usize { assert dst[i] == 1u8 || dst[i] == 2u8 }
    assert dst[1usize] == dst[3usize] && dst[2usize] != dst[1usize]
}

test "direct shortcut cannot advance the shared destination" {
    let mut dst = [99usize; 6]
    let mut scratch = [99usize; 6]
    assert levels(DIRECTED, 6usize, mut dst, mut scratch).is_err()
    assert levels(JOBS, 6usize, mut dst, mut scratch)? == 4usize
    let expect = [3usize, 0usize, 2usize, 0usize, 1usize, 0usize]
    for i in 0usize..6usize { assert dst[i] == expect[i] }
}

test "full byte weight is required to span the pendant" {
    let mut dst = [99usize; 7]
    let mut scratch = [99usize; 7]
    assert forest(BOW, 7usize, mut dst, mut scratch)? == 2usize
    let expect = [0usize, 0usize, 1usize, 4usize, 0usize, 3usize, 6usize]
    for i in 0usize..7usize { assert dst[i] == expect[i] }
}

test "only the hub belongs to both triangles" {
    let mut dst = [99usize; 7]
    assert incidence(BOW, 7usize, mut dst)? == 2usize
    let expect = [2usize, 1usize, 1usize, 1usize, 1usize, 0usize, 0usize]
    for i in 0usize..7usize { assert dst[i] == expect[i] }
}

test "core peeling starts with the isolate then the pendant" {
    let mut dst = [99usize; 7]
    let mut order = [99usize; 7]
    assert decompose(BOW, 7usize, mut dst, mut order)? == 2usize
    let expect = [2usize, 2usize, 2usize, 2usize, 2usize, 1usize, 0usize]
    assert order[0usize] == 6usize && order[1usize] == 5usize
    for i in 0usize..7usize {
        assert dst[i] == expect[i] && order[i] < 7usize
        for j in 0usize..i { assert order[i] != order[j] }
    }
}

test "both root and nonroot are articulation vertices" {
    let mut dst = [99usize; 7]
    let mut scratch = [99usize; 35]
    assert articulations(BOW, 7usize, mut dst, mut scratch)? == 2usize
    assert dst[0usize] == 0usize && dst[1usize] == 3usize
    let mut short = [0usize; 34]
    assert articulations(BOW, 7usize, mut dst, mut short).is_err()
}
"""


def pairs(rows):
    return matrix(len(rows), [(a, b, 1) for a, row in enumerate(rows) for b in row])


CLIENT = CLIENT.replace("DIRECTED", DIRECTED).replace("BOW", BOW)
CLIENT = CLIENT.replace("CLOSURE", pairs([range(5), [1, 3, 4], range(5), [3, 4], [3, 4], [5]]))
CLIENT = CLIENT.replace("SQUARE", pairs([[1, 2], [3, 4], [0, 1, 4], [4], [3], []]))
CLIENT = CLIENT.replace("ODD", matrix(4, [(1, 2, 2), (2, 3, 3), (1, 3, 255)], True))
CLIENT = CLIENT.replace("PATH_GRAPH", matrix(4, [(1, 2, 2), (2, 3, 3)], True))
CLIENT = CLIENT.replace("JOBS", pairs([[], [0], [0], [2], [2], [0, 4]]))


class GraphDocsReview(unittest.TestCase):
    def test_external_client(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            (dest / "src").mkdir()
            manifest = ['[package]', 'name = "graph_client"', 'version = "0.1.0"',
                        'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]']
            for line in CLIENT.splitlines():
                if line.startswith("use "):
                    name = line[4:].split(".", 1)[0]
                    dep = (ROOT / "packages" / name).as_posix()
                    manifest.append(f'{name} = {{ path = "{dep}", capabilities = [] }}')
            (dest / "slime.toml").write_text("\n".join(manifest) + "\n")
            (dest / "src/lib.slime").write_text(CLIENT)
            result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                     "test", str(dest), "--offline", "--no-record", "--json"],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertEqual(json.loads(result.stdout)["passed"], 10)


if __name__ == "__main__":
    unittest.main()
