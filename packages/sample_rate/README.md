# sample_rate

Linearly interpolate signed PCM between two nonzero u32 sampling rates. Emit only instants up to and including the last sample, truncating fractions toward zero. Returns output samples. Discard partial output on error. Apply a separate low-pass filter before downsampling.

```slime
use sample_rate.{resample}

test "example" {
    let mut out = [0i16; 3]
    assert resample([-11i16,4i16], 1u32, 2u32, mut out)? == 3usize
    assert out[1usize] == -3i16 && out[2usize] == 4i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
