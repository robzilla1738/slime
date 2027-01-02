# timestamp_gaps

Find missing integer ticks between nondecreasing timestamps. For each separation larger than the positive tolerance, append the first missing tick and the exclusive end. Return the number of output words. Reject unsorted data and short output before writing.

```slime
use timestamp_gaps.{gaps}

test "example" {
    let mut out = [0u64; 2]
    assert gaps([2u64,4u64,9u64],2u64,mut out)? == 2usize
    assert out[0usize] == 5u64 && out[1usize] == 9u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
