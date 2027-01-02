"""Seeded graph clients. Each program imports only documented public symbols."""
from collections import deque
from itertools import combinations
import graphlib
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "hop_distance": "distances",
    "transitive_closure": "close_paths",
    "strong_components": "components",
    "dag_schedule": "levels",
    "bipartite_graph": "color",
    "spanning_forest": "forest",
    "triangle_count": "incidence",
    "core_numbers": "decompose",
    "cut_vertices": "articulations",
    "graph_square": "two_hops",
}


def oracle(name, n, rng):
    a = [[0 if i == j or rng.random() < 0.72 else rng.randrange(1, 15)
          for j in range(n)] for i in range(n)]
    if name == "dag_schedule":
        order = rng.sample(range(n), n)
        for i in range(n):
            for j in range(n):
                if order[i] > order[j]:
                    a[i][j] = 0
    if name in {"bipartite_graph", "spanning_forest", "triangle_count", "core_numbers", "cut_vertices"}:
        for i in range(n):
            for j in range(i):
                a[i][j] = a[j][i]
    raw = ", ".join(f"{v}u8" for row in a for v in row)
    call = f"let src = [{raw}]\nlet n = {n}usize\n"

    def buf(key, ty="usize", k=n):
        nonlocal call
        call += f"let mut {key} = [0{ty}; {k}]\n"

    def check(seq, ty="usize"):
        expected = ", ".join(f"{v}{ty}" for v in seq)
        return call + f"let expected = [{expected}]\nfor i in 0usize..expected.len() {{ assert out[i] == expected[i] }}"

    def bfs(i, skip=None):
        d = [n]*n
        d[i] = 0
        q = deque([i])
        while q:
            u = q.popleft()
            for v, edge in enumerate(a[u]):
                if edge and d[v] == n and v != skip:
                    d[v] = d[u]+1
                    q.append(v)
        return d

    if name == "hop_distance":
        buf("out")
        buf("q")
        call += "distances(src, n, n - 1usize, mut out, mut q)?\n"
        return check(bfs(n-1))
    if name in {"transitive_closure", "graph_square"}:
        buf("out", "u8", n*n)
        call += f"{LIBS[name]}(src, n, mut out)?\n"
        return check([int(d < n if name == "transitive_closure" else 0 < d <= 2 and d < n)
                      for i in range(n) for d in bfs(i)], "u8")
    if name == "strong_components":
        buf("out")
        buf("stack")
        seen = [bfs(i) for i in range(n)]
        groups = [min(j for j in range(n) if seen[i][j] < n and seen[j][i] < n)
                  for i in range(n)]
        call += f"assert components(src, n, mut out, mut stack)? == {len(set(groups))}usize\n"
        return check(groups)
    if name == "dag_schedule":
        buf("out")
        buf("pending")
        levels = [0]*n
        # order maps each vertex to a rank, so visit the inverse permutation.
        for i in sorted(range(n), key=order.__getitem__):
            levels[i] = max((levels[j]+1 for j in range(n) if a[j][i]), default=0)
        graph = graphlib.TopologicalSorter({
            i: {j for j in range(n) if a[j][i]} for i in range(n)
        })
        graph.prepare()
        round_id = 0
        while graph.is_active():
            ready = graph.get_ready()
            assert all(levels[i] == round_id for i in ready)
            graph.done(*ready)
            round_id += 1
        call += f"assert levels(src, n, mut out, mut pending)? == {max(levels)+1}usize\n"
        return check(levels)
    if name == "bipartite_graph":
        buf("out", "u8")
        buf("q")
        ok = all(d[j] == n or i == j or not a[i][j] or d[i] % 2 != d[j] % 2
                 for root in range(n) for d in [bfs(root)] for i in range(n) for j in range(n))
        call += f"assert color(src, n, mut out, mut q)? == {str(ok).lower()}\n"
        if ok:
            call += "for i in 0usize..n { for j in 0usize..n { if src[i * n + j] != 0u8 { assert out[i] != out[j] } } }"
        return call
    if name == "spanning_forest":
        buf("out")
        buf("cost")
        group = list(range(n))
        total = 0
        for weight, i, j in sorted((a[i][j], i, j) for i,j in combinations(range(n),2) if a[i][j]):
            if group[i] != group[j]:
                total += weight
                group = [group[i] if x == group[j] else x for x in group]
        return call + f"""assert forest(src, n, mut out, mut cost)? == {len(set(group))}usize
let mut sum = 0usize
for v in 0usize..n {{
    if out[v] != v {{
        assert src[v * n + out[v]] != 0u8
        sum += src[v * n + out[v]].to_usize()
    }}
}}
assert sum == {total}usize"""
    buf("out")
    if name == "triangle_count":
        counts = [0]*n
        for i,j,k in combinations(range(n),3):
            if a[i][j] and a[j][k] and a[k][i]:
                for v in (i,j,k):
                    counts[v] += 1
        call += "incidence(src, n, mut out)?\n"
        return check(counts)
    if name == "core_numbers":
        core = [0]*n
        for k in range(1,n):
            nodes = set(range(n))
            while True:
                keep = {i for i in nodes if sum(bool(a[i][j]) for j in nodes) >= k}
                if keep == nodes:
                    break
                nodes = keep
            for v in nodes:
                core[v] = k
        buf("order")
        call += "decompose(src, n, mut out, mut order)?\n"
        return check(core)
    assert name == "cut_vertices"
    def count(skip):
        nodes = set(range(n)) - {skip}
        c = 0
        while nodes:
            c += 1
            nodes -= {i for i,d in enumerate(bfs(min(nodes), skip)) if d < n}
        return c
    expected = [i for i in range(n) if count(i) > count(None)]
    buf("scratch", k=n*5)
    call += f"assert articulations(src, n, mut out, mut scratch)? == {len(expected)}usize\n"
    return check(expected) if expected else call

def cases(name):
    rng = random.Random(91074)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 4, 7, 12, 19):
        checks = oracle(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class GraphClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "graph_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), 7))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
