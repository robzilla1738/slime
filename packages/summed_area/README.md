# summed_area

Index nonempty row-major grayscale images for constant-time region sums. Supply one u64 cell per pixel, preserving width. Query half-open rectangles on the resulting inclusive prefix table. Empty rectangles sum to zero.

```slime
use summed_area.{integrate, rectangle}

test "example" {
    let mut table = [0u64; 6]
    integrate([1u8, 2u8, 3u8, 4u8, 5u8, 6u8], 3usize, mut table)?
    assert rectangle(table, 3usize, 1usize, 0usize, 3usize, 2usize)? == 16u64
    assert rectangle(table, 3usize, 0usize, 0usize, 0usize, 2usize)? == 0u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
