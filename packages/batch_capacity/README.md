# batch_capacity

Minimize peak load when splitting ordered work into at most a given positive number of contiguous batches. Jobs are indivisible. Empty work returns zero. Greedy feasibility checks and binary search require constant storage and at most 64 search passes.

```slime
use batch_capacity.{capacity}

test "example" {
    assert capacity([7u32,2u32,5u32,10u32,8u32], 2usize)? == 18u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
