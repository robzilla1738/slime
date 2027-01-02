# quantile_buckets

Classify samples against an ordered list of integer cut points by binary search. Output the number of cut points less than or equal to each sample, counting ties separately. Return samples written. Reject decreasing cut points or a short output before writes.

```slime
use quantile_buckets.{classify}

test "example" {
    let mut dst = [0usize; 3]
    assert classify([-1i32,0i32,1i32],[0i32,0i32,1i32],mut dst)? == 3usize
    assert dst[0usize] == 0usize && dst[1usize] == 2usize && dst[2usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
