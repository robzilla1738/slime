# run_median

Return the lower median of byte values within each consecutive group of equal byte keys. Repeated nonadjacent keys start separate groups. Pass equally long keys and values and space for one byte per group. Return group count. Validate shape and capacity before writing.

```slime
use run_median.{medians}

test "example" {
    let mut out = [0u8; 2]
    assert medians([4u8,4u8,3u8],[9u8,7u8,8u8],mut out)? == 2usize
    assert out[0usize] == 7u8 && out[1usize] == 8u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
