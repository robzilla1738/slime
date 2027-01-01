# sample_clock

Convert u32 audio block sizes into cumulative end times in u64 nanoseconds. Carry fractional nanoseconds across blocks and round each endpoint down. Positive u32 sample rate. Return count. An overflow leaves completed timestamps, other errors write nothing.

```slime
use sample_clock.{boundaries}

test "example" {
    let mut dst = [0u64; 3]
    assert boundaries([1u32,1u32,1u32],3u32,mut dst)? == 3usize
    assert dst[0usize] == 333333333u64 && dst[2usize] == 1000000000u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
