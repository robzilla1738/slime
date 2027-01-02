# dense_rank

Encode byte-valued observations as contiguous ascending zero-based ranks in linear time and constant scratch space. The returned vocabulary size can be used to size grouped aggregates. Ties retain equal ranks.

```slime
use dense_rank.{rank}

test "example" {
    let mut ids = [0usize; 5]
    let levels = rank([40u8, 3u8, 40u8, 0u8, 255u8], mut ids)?
    assert levels == 4usize && ids[0usize] == ids[2usize]
    assert ids[1usize] == 1usize && ids[3usize] == 0usize && ids[4usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
