# ntp_era

Unfold unsigned 32-bit NTP second fields around an i64 Unix-second pivot. Select the closest era for each word with ties to the earlier instant. Returns number of i64 Unix timestamps. No leap-second correction. Overflow preserves prior results and capacity errors write nothing.

```slime
use ntp_era.{expand}

test "example" {
    let mut dst = [0i64; 2]
    assert expand([4294967295u32,0u32],2085978496i64,mut dst)? == 2usize
    assert dst[0usize] == 2085978495i64 && dst[1usize] == 2085978496i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
