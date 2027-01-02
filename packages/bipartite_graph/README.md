# bipartite_graph

Two-color every connected component by breadth-first search. True returns colors one and two. False means an odd cycle, with partial colors. Queue is scratch. Quadratic time. Use a flat row-major n by n byte matrix with n positive. Zero means no edge. Supply symmetric weights and a zero diagonal. Provide at least n slots per vector and n squared per matrix.

```slime
use bipartite_graph.{color}

test "example" {
    let graph = [0u8, 1u8, 0u8, 1u8, 0u8, 2u8, 0u8, 2u8, 0u8]
    let mut out = [0u8; 3]
    let mut work = [0usize; 3]
    assert color(graph, 3usize, mut out, mut work)?
    assert out[0usize] == out[2usize] && out[1usize] != out[2usize]
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded graph inputs of increasing lengths to a Python reference.
