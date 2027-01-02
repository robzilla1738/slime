# word_wrap

Reflow a paragraph at a positive width in bytes. Collapse runs of ASCII spaces, tabs, CR and LF to one separator, discard leading and trailing whitespace and place LF between lines. Keep overlong words intact on a line of their own. Returns the written byte count. An output buffer as long as the input always suffices.

```slime
use word_wrap.{wrap}

test "example" {
    let mut out = [0u8; 10]
    assert wrap(" foo  bar  hi ".as_bytes(), 7usize, mut out)? == 10usize
    assert out[3usize] == 32u8 && out[7usize] == 10u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
