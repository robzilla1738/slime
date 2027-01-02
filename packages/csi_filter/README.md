# csi_filter

Strip ESC [ control sequences (parameter, intermediate and final bytes) from terminal logs while preserving all other bytes. Reject malformed or incomplete CSI. Returns the written length. Discard partial output on error. Other escapes pass through, so this is unsuitable for sanitizing untrusted terminal output.

```slime
use csi_filter.{strip}

test "example" {
    let mut out = [0u8; 2]
    assert strip([65u8, 27u8, 91u8, 48u8, 109u8, 66u8], mut out)? == 2usize
    assert out[1usize] == 66u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded developer tool inputs of increasing lengths to a Python reference.
