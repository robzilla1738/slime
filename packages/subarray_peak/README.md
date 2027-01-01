# subarray_peak

Return the largest sum over a nonempty contiguous range plus its start and exclusive end. Break ties by earliest start then earliest end. Linear time and constant storage. Empty input and unrepresentable results return errors.

```slime
use subarray_peak.{peak}

test "example" {
    let (best, lo, hi) = peak([-1i32, 4i32, -1i32, 3i32, -8i32])?
    assert best == 6i64 && lo == 1usize && hi == 4usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
