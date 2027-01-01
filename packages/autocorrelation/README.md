# autocorrelation

Compute raw, uncentered sample autocorrelation for signed PCM. Output length requests consecutive lags starting at zero and must not exceed input length. Integer products accumulate in signed 64 bits. Discard output on accumulation overflow.

```slime
use autocorrelation.{lags}

test "example" {
    let mut sums = [0i64; 3]
    lags([3i16, -1i16, 2i16], mut sums)?
    assert sums[0usize] == 14i64 && sums[1usize] == -5i64 && sums[2usize] == 6i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
