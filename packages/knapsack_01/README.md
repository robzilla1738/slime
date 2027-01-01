# knapsack_01

Select items at most once under an integer weight limit and return the greatest total value. Weights and values must have equal lengths. Zero-weight items are allowed. Supply limit plus one scratch cells. Time is proportional to item count times the number of cells.

```slime
use knapsack_01.{maximize}

test "example" {
    let mut work = [0u64; 6]
    assert maximize([2u32, 3u32, 4u32], [3u32, 4u32, 5u32], 5usize, mut work)? == 7u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
