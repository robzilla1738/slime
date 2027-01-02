# component_map

Label four-connected islands of nonzero pixels in a nonempty row-major mask. Provide a width, one output usize per pixel and at least as many scratch cells. Returns the island count. Zero labels mean background. Positive labels follow first pixel order.

```slime
use component_map.{components}

test "example" {
    let mut out = [0usize; 6]
    let mut q = [0usize; 6]
    assert components([8u8, 0u8, 5u8, 3u8, 0u8, 1u8], 3usize, mut out, mut q)? == 2usize
    assert out[3usize] == 1usize && out[4usize] == 0usize && out[5usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
