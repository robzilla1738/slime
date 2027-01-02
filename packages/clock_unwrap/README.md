# clock_unwrap

Extend a sampled 16-bit counter to u64 ticks, starting at its first reading. Require forward steps smaller than half the modulus, including across rollover. Equal samples are valid. Return count. Ambiguous steps or overflow leave the validated prefix. Short output fails before writing.

```slime
use clock_unwrap.{unwrap_ticks}

test "example" {
    let mut dst = [0u64; 3]
    assert unwrap_ticks([65535u16,0u16,7u16],mut dst)? == 3usize
    assert dst[2usize] == 65543u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded calendar and timing inputs of increasing lengths to a Python reference.
