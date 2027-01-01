# weighted_schedule

Maximize total reward from nonoverlapping half-open intervals sorted by finish time. Parallel arrays must have equal length, with start strictly before finish. Supply one more scratch cell than jobs. Binary search and dynamic programming take O(n log n) time.

```slime
use weighted_schedule.{optimum}

test "example" {
    let mut work = [0u64; 4]
    assert optimum([1u32, 1u32, 3u32], [3u32, 5u32, 6u32], [4u32, 8u32, 7u32], mut work)? == 11u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
