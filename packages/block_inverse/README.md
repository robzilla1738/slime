# block_inverse

Invert a byte Burrows-Wheeler block from its last column and zero-based original row. Uses stable counting and LF mapping in linear time with one scratch index per byte. Row zero represents an empty block. Invalid row or insufficient space leaves output intact. Use a separate checksum to validate the block.

```slime
use block_inverse.{restore}

test "example" {
    let mut link = [0usize; 6]
    let mut out = [0u8; 6]
    assert restore("nnbaaa".as_bytes(), 3usize, mut link, mut out)? == 6usize
    for i in 0usize..6usize { assert out[i] == "banana".as_bytes()[i] }
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded sequence and indexing inputs of increasing lengths to a Python reference.
