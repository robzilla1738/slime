# xml_escape

Escape the five predefined XML characters in already validated XML UTF-8 text or attribute values. Other bytes pass through unchanged. Returns bytes written. Discard the output on error.

```slime
use xml_escape.{escape}

test "example" {
    let mut out = [0u8; 10]
    assert escape([60u8, 34u8], mut out)? == 10usize
    assert out[0usize] == 38u8 && out[9usize] == 59u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
