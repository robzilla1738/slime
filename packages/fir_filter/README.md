# fir_filter

Compute full linear convolution with signed integer taps in causal order. Include the zero-padded tail. For nonempty input and taps reserve at least input length plus tap count minus one samples. Returns the output count. Discard output on signed 64-bit accumulation overflow.

```slime
use fir_filter.{filter}

test "example" {
    let mut y = [0i64; 4]
    assert filter([3i16, 2i16, 1i16], [1i16, -1i16], mut y)? == 4usize
    assert y[0usize] == 3i64 && y[1usize] == -1i64
    assert y[2usize] == -1i64 && y[3usize] == -1i64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
