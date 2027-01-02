# bilinear_resize

Resample a nonempty grayscale image into a nonempty destination. Supply both row widths. Heights follow from slice lengths. Endpoints align, a one-pixel destination axis samples the first coordinate, and rounding happens once with ties up. Dimensions must fit u32 and the output pixel count must fit u64 divided by 256.

```slime
use bilinear_resize.{resize}

test "example" {
    let mut out = [0u8; 9]
    resize([0u8, 50u8, 100u8, 150u8], 2usize, mut out, 3usize)?
    assert out[4usize] == 75u8 && out[7usize] == 125u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
