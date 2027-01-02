# rate_change

Compute adjacent relative changes in signed basis points. Divide each difference times 10000 by its preceding value toward zero. Only the final sample may be zero. Return the number of changes. Empty and singleton inputs produce no changes. Check inputs and capacity before writing.

```slime
use rate_change.{changes}

test "example" {
    let mut dst = [0i64; 2]
    assert changes([3u32,4u32,0u32],mut dst)? == 2usize
    assert dst[0usize] == 3333i64 && dst[1usize] == -10000i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
