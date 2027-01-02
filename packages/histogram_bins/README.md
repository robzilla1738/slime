# histogram_bins

Bin signed observations with strictly increasing integer edges. The first bin is below the first edge and the last includes all values at or above the last edge. Equality goes right. Return the bin count. Validate all edges and output capacity before writing.

```slime
use histogram_bins.{counts}

test "example" {
    let mut dst = [0u64;3]
    assert counts([-2i32,0i32,1i32,9i32],[0i32,9i32],mut dst)? == 3usize
    assert dst[1usize] == 2u64 && dst[2usize] == 1u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
