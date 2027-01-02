# unix_mode

Format the low twelve Unix permission bits as nine ASCII bytes, including setuid, setgid and sticky flags. Reject higher bits. Parsing requires exactly nine characters. Formatting accepts any buffer of at least nine bytes and returns the written size.

```slime
use unix_mode.{format_mode, parse_mode}

test "example" {
    let mut out = [0u8; 9]
    assert format_mode(2541u32, mut out)? == 9usize
    assert out[2usize] == 115u8
    assert parse_mode(out)? == 2541u32
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
