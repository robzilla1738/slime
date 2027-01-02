# nearest_fill

Replace missing i32 observations by the nearest valid index. A parallel u8 mask must contain only zero (missing) and one (present). Ties choose the earlier sample. Empty input succeeds, a nonempty all-missing series fails. Returns entries written after validating all inputs. Linear time.

```slime
use nearest_fill.{fill}

test "example" {
    let mut out = [0i32; 3]
    assert fill([8i32, 0i32, 3i32], [1u8, 0u8, 1u8], mut out)? == 3usize
    assert out[1usize] == 8i32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
