# integer_root

Compute floor square roots with exact remainders for unsigned 64-bit values. Write alternating root and remainder, returning output element count. Reject short output before writing.

```slime
use integer_root.{roots}

test "example" {
    let mut dst = [0u64;2]
    assert roots([35u64],mut dst)? == 2usize
    assert dst[0usize] == 5u64 && dst[1usize] == 10u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
