# ordered_dither

Convert grayscale to monochrome with a tiled 4 by 4 Bayer threshold matrix. Supply a nonempty row-major image, width and equal-sized destination. Threshold ties produce white.

```slime
use ordered_dither.{bayer4}

test "example" {
    let mut out = [0u8; 4]
    bayer4([128u8; 4], 2usize, mut out)?
    assert out[0usize] == 255u8 && out[1usize] == 0u8
    assert out[2usize] == 0u8 && out[3usize] == 255u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
