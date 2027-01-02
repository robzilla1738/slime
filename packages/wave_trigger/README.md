# wave_trigger

Return the sample indices of rising edges with hysteresis and holdoff. Start disarmed. A sample at or below low arms the detector and a sample at or above high consumes that arm. Record only triggers at least spacing samples after the last recorded trigger. Return count or discard partial output on error.

```slime
use wave_trigger.{edges}

test "example" {
    let mut out = [0usize; 2]
    assert edges([-1i16,2i16,-1i16,3i16,-1i16,4i16], -1i16, 2i16, 3usize, mut out)? == 2usize
    assert out[0usize] == 1usize && out[1usize] == 5usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
