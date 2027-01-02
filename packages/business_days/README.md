# business_days

Count working days in each flat half-open start,end pair of i32 days since 1970-01-01. Pass a u8 weekday mask (Monday bit 0 through Sunday bit 6) and strictly increasing i32 holiday days. Return count of i64 results. Reject invalid masks, holidays or ranges. Invalid ranges may leave earlier results.

```slime
use business_days.{counts}

test "example" {
    let mut out = [0i64; 1]
    assert counts([0i32,7i32],31u8,[1i32,2i32],mut out)? == 1usize
    assert out[0usize] == 4i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
