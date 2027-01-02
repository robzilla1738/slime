# transitive_closure

Compute reflexive transitive closure by Warshall's algorithm. Output is a zero or one reachability matrix, including the diagonal. Return the number of reachable pairs. Cubic time. Use a flat row-major n by n byte matrix with n positive. Zero means no edge. Other values indicate directed edges. Provide at least n slots per vector and n squared per matrix.

```slime
use transitive_closure.{close_paths}

test "example" {
    let graph = [0u8, 1u8, 0u8, 0u8, 0u8, 2u8, 0u8, 0u8, 0u8]
    let mut out = [0u8; 9]
    assert close_paths(graph, 3usize, mut out)? == 6usize
    assert out[2usize] == 1u8 && out[6usize] == 0u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded graph inputs of increasing lengths to a Python reference.
