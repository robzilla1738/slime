# range_delta

Aggregate signed increments over half-open index ranges in linear time. Supply matching arrays of starts, ends and increments. Overwrite every destination cell with the sum of covering increments and return its length. Validate all ranges before writing. Supports up to 4294967295 ranges.

```slime
use range_delta.{apply_ranges}

test "example" {
    let mut dst = [0i64; 3]
    assert apply_ranges([0usize,1usize],[2usize,3usize],[4i32,-3i32],mut dst)? == 3usize
    assert dst[0usize] == 4i64 && dst[1usize] == 1i64 && dst[2usize] == -3i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
