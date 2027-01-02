# flood_fill

Recolor the four-connected region containing a given linear index in a nonempty row-major grayscale image. Supply at least one usize of scratch per pixel. Returns the number changed, including zero if the colors match.

```slime
use flood_fill.{fill}

test "example" {
    let mut image = [3u8, 3u8, 7u8, 7u8, 3u8, 7u8]
    let mut q = [0usize; 6]
    assert fill(mut image, 3usize, 1usize, 4u8, mut q)? == 3usize
    assert image[4usize] == 4u8 && image[5usize] == 7u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
