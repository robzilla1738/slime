# gray_morphology

Find grayscale contours by subtracting square erosion from dilation. Supply a nonempty row-major image, width, radius and equal-sized destination. Neighborhoods clip to the image. Radius zero produces black.

```slime
use gray_morphology.{gradient}

test "example" {
    let mut out = [0u8; 4]
    gradient([3u8, 4u8, 17u8, 15u8], 4usize, 1usize, mut out)?
    assert out[0usize] == 1u8 && out[1usize] == 14u8 && out[3usize] == 2u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
