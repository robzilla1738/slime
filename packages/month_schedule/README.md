# month_schedule

Generate n calendar dates from a Gregorian i32 YYYYMMDD anchor inclusive, stepping by positive u32 months. Clamp each term independently to month end. Years 1 through 9999. Return count. Invalid dates, overflow and capacity errors leave output untouched.

```slime
use month_schedule.{schedule}

test "example" {
    let mut dst = [0i32; 3]
    assert schedule(20240131i32,1u32,3usize,mut dst)? == 3usize
    assert dst[1usize] == 20240229i32 && dst[2usize] == 20240331i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
