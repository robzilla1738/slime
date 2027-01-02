# git_object

Build or parse a canonical Git object header without its payload. Types are blob, tree, commit and tag. The header ends with NUL and contains a decimal u64 size without leading zeros. The writer returns bytes written. The parser returns the type length and payload size.

```slime
use git_object.{header, parse_header}

test "example" {
    let mut out = [0u8; 8]
    assert header("tree".as_bytes(), 11u64, mut out)? == 8usize
    let (k, len) = parse_header(out)?
    assert k == 4usize && len == 11u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
