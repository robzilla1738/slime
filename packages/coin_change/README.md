# coin_change

Find the fewest coins needed to make an exact amount from unlimited positive denominations. Return None when unreachable. Supply amount plus one scratch cells. O(amount times denominations).

```slime
use coin_change.{fewest}

test "example" {
    let mut work = [0usize; 7]
    assert fewest([1u32,3u32,4u32], 6usize, mut work)? == Some(2usize)
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
