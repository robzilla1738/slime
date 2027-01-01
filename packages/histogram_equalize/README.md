# histogram_equalize

Stretch a grayscale image using its cumulative histogram. The first occupied bin maps to zero, the last to 255, intermediate values round to nearest with ties up. Constant images stay unchanged. Supply one output byte per input byte.

```slime
use histogram_equalize.{equalize}

test "example" {
    let mut out = [0u8; 4]
    equalize([12u8, 12u8, 18u8, 47u8], mut out)?
    assert out[0usize] == 0u8 && out[2usize] == 128u8 && out[3usize] == 255u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
