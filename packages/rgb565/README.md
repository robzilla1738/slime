# rgb565

Convert tightly packed RGB8 triples and RGB565 words in either direction.

Red occupies bits 15–11, green 10–5 and blue 4–0. Both operations
round to the nearest representable channel value. `pack` returns the
number of 16-bit words written. `unpack` returns the number of bytes
written. Incomplete triples return `InvalidShape`, insufficient space
returns `Capacity`.

```slime
use rgb565.{pack, unpack}

test "example" {
    let mut words = [0u16; 1]
    assert pack([255u8,128u8,0u8], mut words)? == 1usize
    assert words[0usize] == 0xfc00u16
    let mut rgb = [0u8; 3]
    assert unpack(words, mut rgb)? == 3usize && rgb[1usize] == 130u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
