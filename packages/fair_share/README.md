# fair_share

Apportion a u32 total by nonnegative u32 weights using largest remainders. Earlier indices win ties. Requires a positive weight sum fitting u64. Returns the number of allocations, whose sum is exactly the total. Validates inputs and capacity first. Uses at most 64 linear passes to select the remainder threshold.

```slime
use fair_share.{allocate}

test "example" {
    let mut shares = [0u32; 3]
    assert allocate(7u32, [1u32, 1u32, 2u32], mut shares)? == 3usize
    assert shares[0usize] == 2u32 && shares[1usize] == 2u32 && shares[2usize] == 3u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
