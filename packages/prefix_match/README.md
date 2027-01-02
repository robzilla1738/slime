# prefix_match

Compute the Z array in linear time. Each output counts bytes shared with the start at that offset, including the whole input at offset zero. Output needs one cell per byte and remains untouched on capacity errors.

```slime
use prefix_match.{lengths}

test "example" {
    let mut out = [0usize; 5]
    assert lengths("ababa".as_bytes(), mut out)? == 5usize
    assert out[2usize] == 3usize && out[4usize] == 1usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
