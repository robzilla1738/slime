# rolling_bounds

Linear-time running minima and maxima on bytes. Supply a scratch queue of at least one window and output for twice the number of complete windows. Output stores all minima followed by all maxima. The window width must be positive and fit the input.

```slime
use rolling_bounds.{extrema}

test "example" {
    let mut result = [0u8; 6]
    let mut queue = [0usize; 2]
    extrema([1u8, 5u8, 4u8, 7u8], 2usize, mut queue, mut result)?
    assert result[0usize] == 1u8 && result[1usize] == 4u8 && result[2usize] == 4u8
    assert result[3usize] == 5u8 && result[4usize] == 5u8 && result[5usize] == 7u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
