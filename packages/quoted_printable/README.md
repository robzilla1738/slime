# quoted_printable

Encode binary MIME quoted-printable, escaping all whitespace and inserting soft CRLF breaks at most every 75 payload columns. Decode hex escapes, soft breaks and literal CRLFs. Strip trailing transport whitespace and reject bare CR or LF, invalid literals and broken escapes. Both functions return the number of output elements written. An error may leave a partial prefix.

```slime
use quoted_printable.{encode, decode}

test "example" {
    let mut buf = [0u8; 4]
    assert encode([61u8,65u8], mut buf)? == 4usize
    let mut out = [0u8; 2]
    assert decode(buf, mut out)? == 2usize && out[0usize] == 61u8
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded binary inputs of increasing lengths to a Python reference.
