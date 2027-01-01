# shell_quote

Quote one POSIX shell argument as a single-quoted byte string. An embedded apostrophe closes the quotes, emits an escaped apostrophe and resumes quoting. NUL is rejected. Returns bytes written, discarding the prefix on error is the caller’s responsibility.

```slime
use shell_quote.{quote}

test "example" {
    let mut out = [0u8; 8]
    assert quote([97u8, 39u8, 98u8], mut out)? == 8usize
    assert out[3usize] == 92u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
