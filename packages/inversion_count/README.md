# inversion_count

Count pairs that are out of ascending order and sort the input in place. Equal keys do not count. Supply n scratch cells. Iterative merge passes take O(n log n). Overflow returns an error and can leave partially sorted data.

```slime
use inversion_count.{inversions}

test "example" {
    let mut values = [3u32, 1u32, 2u32, 1u32]
    let mut temp = [0u32; 4]
    assert inversions(mut values, mut temp)? == 4u64
    assert values[0usize] == 1u32 && values[3usize] == 3u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded planning and sequence inputs of increasing lengths to a Python reference.
