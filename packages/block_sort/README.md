# block_sort

Burrows-Wheeler transform for byte blocks. Provide one workspace index and one destination byte per input byte. Encoding returns the primary row (zero for empty input), decoding returns bytes written. Equal rotations sort by source offset. Heap sorting costs at most O(n² log n) byte comparisons, so prefer small blocks. Decoding is linear. Discard partial output on error.

```slime
use block_sort.{encode, decode}

test "example" {
    let mut work = [0usize; 3]
    let mut buf = [0u8; 3]
    let mut out = [0u8; 3]
    let row = encode([2u8,1u8,2u8], mut buf, mut work)?
    assert row == 1usize && buf[2usize] == 1u8
    assert decode(buf, row, mut out, mut work)? == 3usize
    assert out[1usize] == 1u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded compression inputs of increasing lengths to a Python reference.
