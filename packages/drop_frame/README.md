# drop_frame

Convert zero-based 30000/1001 video frame offsets into SMPTE drop-frame labels packed as decimal HHMMSSFF u32. Wrap at 24 hours. Skip labels 00 and 01 at non-tenth minutes. Return count or fail before writing for short output.

```slime
use drop_frame.{labels}

test "example" {
    let mut dst = [0u32; 2]
    assert labels([1800u32,17982u32],mut dst)? == 2usize
    assert dst[0usize] == 10002u32 && dst[1usize] == 100000u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
