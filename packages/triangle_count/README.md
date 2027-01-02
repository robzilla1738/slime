# triangle_count

Count the triangles touching each vertex, ignoring edge weights. Return the highest local count. Each triple is visited once. Per-vertex counts fit because the matrix itself fits in memory. Cubic worst-case time. Use a flat row-major n by n byte matrix with n positive. Zero means no edge. Supply symmetric weights and a zero diagonal. Provide at least n slots per vector and n squared per matrix.

```slime
use triangle_count.{incidence}

test "example" {
    let graph = [0u8, 1u8, 0u8, 1u8, 0u8, 2u8, 0u8, 2u8, 0u8]
    let mut out = [0usize; 3]
    assert incidence(graph, 3usize, mut out)? == 0usize
    assert out[1usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded graph inputs of increasing lengths to a Python reference.
