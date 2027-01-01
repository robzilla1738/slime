# median_filter

Remove isolated grayscale noise with a 3 by 3 median. Supply a nonempty row-major image, its width and an equally sized output. Edge samples repeat.

```slime
use median_filter.{median3}

test "example" {
    let mut out = [0u8; 5]
    median3([2u8, 2u8, 245u8, 2u8, 7u8], 5usize, mut out)?
    assert out[2usize] == 2u8 && out[4usize] == 7u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
