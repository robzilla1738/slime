# byte_dump

Write a single hex dump row from an offset and up to sixteen bytes. Format is eight lowercase hex digits, two spaces, a space-separated hexadecimal field padded to 47 columns, two spaces and a pipe-delimited printable ASCII column. Nonprintable bytes become dots. Returns bytes written, without a newline.

```slime
use byte_dump.{row}

test "example" {
    let mut buf = [0u8; 77]
    assert row(255u32, [65u8, 0u8], mut buf)? == 63usize
    assert buf[7usize] == 102u8 && buf[61usize] == 46u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
