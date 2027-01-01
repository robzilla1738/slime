# event_dedup

Filter timestamped byte keys by a minimum separation per key. Retain the first and then any event at least that many ticks after the last retained occurrence. Return retained indices in source order and their count. Require equally long keys and nondecreasing times. Validate output capacity before writing.

```slime
use event_dedup.{distinct}

test "example" {
    let mut out = [0usize; 2]
    assert distinct([3u64,4u64,5u64],[1u8; 3],2u64,mut out)? == 2usize
    assert out[1usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
