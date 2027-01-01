# range_join

Linear window join on two nondecreasing i32 timelines. For each event t, return a pair of zero-based indices delimiting all reference values from t − before through t + after inclusive. The first index is included, the second excluded. Returns slots written. Checks ordering and output size before writing.

```slime
use range_join.{bounds}

test "example" {
    let mut out = [0usize; 4]
    assert bounds([2i32, 7i32], [1i32, 3i32, 4i32], 1u32, 1u32, mut out)? == 4usize
    assert out[0usize] == 0usize && out[1usize] == 2usize
    assert out[2usize] == 3usize && out[3usize] == 3usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
