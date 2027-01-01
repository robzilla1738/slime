# line_index

Build zero-based line starts in a byte buffer, treating LF, CR and CRLF as one break each. Always include offset zero and keep an empty final line after a trailing break. Pass only the filled prefix to line_at, which uses binary search to find the line containing a byte or EOF. Positions beyond EOF map to the final line. Offsets must have been produced by starts.

```slime
use line_index.{starts, line_at}

test "example" {
    let mut lines = [0usize; 3]
    assert starts([97u8, 13u8, 10u8, 98u8, 10u8], mut lines)? == 3usize
    assert line_at(lines, 2usize)? == 0usize
    assert line_at(lines, 3usize)? == 1usize
    assert line_at(lines, 5usize)? == 2usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
