# channel_matrix

Mix interleaved signed PCM frames through a rectangular matrix. Supply the input channel count and a row of signed Q15 coefficients for each output channel. Each dot product truncates toward zero and saturates to i16. Returns scalar samples written. Discard partial output on accumulation overflow.

```slime
use channel_matrix.{mix}

test "example" {
    let mut mono = [0i16; 2]
    assert mix([4i16,6i16,-9i16,1i16], 2usize, [16384i16,16384i16], mut mono)? == 2usize
    assert mono[0usize] == 5i16 && mono[1usize] == -4i16
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded digital signal inputs of increasing lengths to a Python reference.
