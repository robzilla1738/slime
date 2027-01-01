# dag_schedule

Schedule unit tasks into the earliest parallel rounds respecting prerequisite edges. Return the number of rounds. Sources have level zero. A cycle returns InvalidInput and leaves partial levels. Provide scratch indegrees. Quadratic time. Use a flat row-major n by n byte matrix with n positive. Zero means no edge. Other values indicate directed edges. Provide at least n slots per vector and n squared per matrix.

```slime
use dag_schedule.{levels}

test "example" {
    let graph = [0u8, 1u8, 0u8, 0u8, 0u8, 2u8, 0u8, 0u8, 0u8]
    let mut out = [0usize; 3]
    let mut work = [0usize; 3]
    assert levels(graph, 3usize, mut out, mut work)? == 3usize
    assert out[2usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded graph inputs of increasing lengths to a Python reference.
