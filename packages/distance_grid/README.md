# distance_grid

Compute the Manhattan distance to the nearest zero in two linear sweeps. Supply a nonempty row-major mask, width and one usize per pixel. Without a zero seed the operation fails before writing.

```slime
use distance_grid.{manhattan}

test "example" {
    let mut out = [0usize; 6]
    manhattan([1u8, 1u8, 0u8, 1u8, 1u8, 1u8], 3usize, mut out)?
    assert out[3usize] == 3usize && out[5usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded images of increasing sizes to a Python reference.
