# utf8_scan

Index UTF-8 scalar start offsets in bytes. Returns the number of Unicode scalar values and omits the end sentinel. Accepts NUL and noncharacters. Rejects overlong encodings, stray continuation bytes, surrogates and code points above U+10FFFF. Invalid input and short buffers leave the output untouched.

```slime
use utf8_scan.{offsets}

test "example" {
    let mut at = [0usize; 3]
    assert offsets("a🎯é".as_bytes(), mut at)? == 3usize
    assert at[2usize] == 5usize
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
