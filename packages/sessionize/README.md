# sessionize

Partition ordered timestamps into zero-based sessions whenever a gap strictly exceeds the timeout. Duplicate times stay together. Returns the number of sessions, zero for empty input. Reordered streams fail before any write.

```slime
use sessionize.{groups}

test "example" {
    let mut ids = [0usize; 5]
    let count = groups([2u64, 3u64, 3u64, 9u64, 11u64], 2u64, mut ids)?
    assert count == 2usize && ids[2usize] == 0usize && ids[4usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
