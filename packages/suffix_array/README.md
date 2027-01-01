# suffix_array

Build a sorted index of all nonempty suffixes of a byte string. Output contains zero-based offsets in ascending unsigned lexicographic order, ties resolved by shortest suffix first. Each of order, ranks and temp needs at least n usize entries. Prefix doubling with merge sort takes O(n log² n) time.

```slime
use suffix_array.{suffixes}

test "example" {
    let mut order = [0usize; 6]
    let mut rank = [0usize; 6]
    let mut temp = [0usize; 6]
    suffixes("banana".as_bytes(), mut order, mut rank, mut temp)?
    assert order[0usize] == 5usize && order[1usize] == 3usize
    assert order[2usize] == 1usize && order[3usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
