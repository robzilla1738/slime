# csr_transpose

Transpose a sparse matrix pattern in compressed sparse row format, preserving repeated entries. Supply nondecreasing row offsets from zero through the number of zero-based column indices and a column count. Output concatenates columns + 1 offsets and the sorted original row numbers. Returns slots written. Validates all inputs before writing. Linear in rows, columns and entries.

```slime
use csr_transpose.{transpose}

test "example" {
    let mut out = [0usize; 6]
    assert transpose([0usize, 2usize, 3usize], [1usize, 0usize, 0usize], 2usize, mut out)? == 6usize
    assert out[0usize] == 0usize && out[1usize] == 2usize && out[2usize] == 3usize
    assert out[3usize] == 0usize && out[4usize] == 1usize && out[5usize] == 0usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
