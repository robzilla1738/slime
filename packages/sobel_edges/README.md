# sobel_edges

Detect grayscale edges with two Sobel kernels and saturated absolute gradient sum. Supply a nonempty row-major image, width and equal-sized destination. Borders replicate.

```slime
use sobel_edges.{edges}

test "example" {
    let mut out = [0u8; 4]
    edges([0u8, 0u8, 24u8, 24u8], 4usize, mut out)?
    assert out[0usize] == 0u8 && out[1usize] == 96u8 && out[2usize] == 96u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
