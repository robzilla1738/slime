# time_bucket

Group sorted i32 timestamps by fixed-width windows relative to a signed anchor, including times before the anchor. Emit flat i64 pairs of window start and count, skipping empty windows. Returns number of entries written, twice the groups. Reject descending times or a nonpositive width. Errors may leave complete pairs.

```slime
use time_bucket.{rollup}

test "example" {
    let mut dst = [0i64; 4]
    assert rollup([-3i32,0i32,1i32],1i32,5i32,mut dst)? == 4usize
    assert dst[0usize] == -4i64 && dst[1usize] == 2i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
