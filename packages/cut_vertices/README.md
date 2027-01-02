# cut_vertices

Find articulation vertices with iterative depth-first search and low links. Return the count and read that prefix of out in ascending order. Provide 5n scratch slots. Quadratic time. Use a flat row-major n by n byte matrix with n positive. Zero means no edge. Supply symmetric weights and a zero diagonal. Provide at least n slots per vector and n squared per matrix.

```slime
use cut_vertices.{articulations}

test "example" {
    let graph = [0u8, 1u8, 0u8, 1u8, 0u8, 2u8, 0u8, 2u8, 0u8]
    let mut out = [0usize; 3]
    let mut work = [0usize; 15]
    assert articulations(graph, 3usize, mut out, mut work)? == 1usize
    assert out[0usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded graph inputs of increasing lengths to a Python reference.
