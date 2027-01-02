# window_quantile

Sliding order statistics on byte samples using a 256-bin frequency table. Supply a zero-based rank within each complete window. Rank zero takes the minimum. Rank width / 2 selects the upper median. Output needs length minus width plus one elements.

```slime
use window_quantile.{select_rank}

test "example" {
    let mut medians = [0u8; 3]
    select_rank([1u8, 9u8, 3u8, 5u8, 7u8], 3usize, 1usize, mut medians)?
    assert medians[0usize] == 3u8 && medians[1usize] == 5u8 && medians[2usize] == 5u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded series of increasing lengths to a Python reference.
