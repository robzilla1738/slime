# hop_distance

Compute directed unweighted distances by breadth-first search and return the reachable count. Unreachable vertices get n. The queue is scratch. Runs in quadratic time. Use a flat row-major n by n byte matrix with n positive. Zero means no edge. Other values indicate directed edges. Provide at least n slots per vector and n squared per matrix.

```slime
use hop_distance.{distances}

test "example" {
    let graph = [0u8, 1u8, 0u8, 0u8, 0u8, 2u8, 0u8, 0u8, 0u8]
    let mut out = [0usize; 3]
    let mut work = [0usize; 3]
    assert distances(graph, 3usize, 0usize, mut out, mut work)? == 3usize
    assert out[2usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded graph inputs of increasing lengths to a Python reference.
