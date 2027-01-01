# pivot_count

Build a row-major contingency table for paired zero-based category codes. Supply dimensions and one output slot per cell. Returns cells written, including zeros for absent pairs. Validates lengths, product, codes and capacity before clearing only the result region. Linear time in observations plus cells.

```slime
use pivot_count.{tabulate}

test "example" {
    let mut cells = [9usize; 4]
    assert tabulate([0usize, 1usize, 1usize], [1usize, 0usize, 0usize], 2usize, 2usize, mut cells)? == 4usize
    assert cells[0usize] == 0usize && cells[1usize] == 1usize && cells[2usize] == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded relational and allocation inputs of increasing lengths to a Python reference.
