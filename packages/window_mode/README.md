# window_mode

Find the most frequent byte in each complete sliding window, resolving ties to the smallest byte. Width must be positive and fit the input. Supply one output byte per window. Return bytes written. Check shape and capacity first.

```slime
use window_mode.{modes}

test "example" {
    let mut dst = [0u8; 2]
    assert modes([7u8,2u8,7u8,4u8],3usize,mut dst)? == 2usize
    assert dst[0usize] == 7u8 && dst[1usize] == 2u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
