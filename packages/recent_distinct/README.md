# recent_distinct

Compute exact LRU stack distances for a byte-key trace. Return 256 for a cold access and otherwise the distinct key count since its previous occurrence. Supply one output per access. Return the output count or a capacity error without writes.

```slime
use recent_distinct.{stack_distance}

test "example" {
    let mut out = [0usize; 5]
    assert stack_distance([3u8,2u8,2u8,1u8,3u8],mut out)? == 5usize
    assert out[0usize] == 256usize && out[2usize] == 0usize && out[4usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded event and signal inputs of increasing lengths to a Python reference.
