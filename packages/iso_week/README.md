# iso_week

Convert positive Gregorian dates (i32 YYYYMMDD, years 1 through 9999) to ISO week dates packed as i32 YYYYWWD. Monday is 1. The week year can differ from the calendar year. Return the count. Bad dates leave only earlier results. Short outputs fail before writing.

```slime
use iso_week.{week_dates}

test "example" {
    let mut dst = [0i32; 2]
    assert week_dates([20210101i32,20191230i32], mut dst)? == 2usize
    assert dst[0usize] == 2020535i32 && dst[1usize] == 2020011i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
