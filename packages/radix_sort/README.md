# radix_sort

Stable ascending bytewise radix sort for unsigned 32-bit keys. Sort a matching array of row identifiers alongside the keys. Provide two scratch arrays of at least the input length. Four passes run in linear time.

```slime
use radix_sort.{sort_rows}

test "example" {
    let mut keys = [7u32, 0u32, 4294967295u32, 7u32, 65536u32]
    let mut ids = [0usize, 1usize, 2usize, 3usize, 4usize]
    let mut a = [0u32; 5]
    let mut b = [0usize; 5]
    sort_rows(mut keys, mut ids, mut a, mut b)?
    assert keys[0usize] == 0u32 && keys[4usize] == 4294967295u32
    assert ids[1usize] == 0usize && ids[2usize] == 3usize
    assert ids[3usize] == 4usize
    let mut short = [0usize; 1]
    assert sort_rows(mut keys, mut ids, mut a, mut short).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
