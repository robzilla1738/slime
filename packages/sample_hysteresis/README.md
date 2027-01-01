# sample_hysteresis

Detect signal transitions using two thresholds. Start low, switch high at or above the upper threshold and low at or below the lower threshold. Require lower strictly below upper. Return the count of alternating transition indices. Reject short output before writing.

```slime
use sample_hysteresis.{edges}

test "example" {
    let mut out = [0usize; 2]
    assert edges([3i32,2i32,1i32,0i32],0i32,3i32,mut out)? == 2usize
    assert out[0usize] == 0usize && out[1usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
