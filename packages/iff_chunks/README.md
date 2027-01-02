# iff_chunks

Index a big-endian IFF chunk stream without copying its payloads.

Pass adjacent chunks, each with a four-byte identifier, big-endian u32
length and payload, plus one pad byte for odd sizes. This only indexes
the supplied level. It writes payload offset and unpadded length pairs
and returns the number of usize elements written. Missing bytes return
`InvalidData`. Short output returns `Capacity`.

```slime
use iff_chunks.{chunks}

test "example" {
    let mut spans = [0usize; 2]
    let src = [78u8,65u8,77u8,69u8,0u8,0u8,0u8,1u8,97u8,0u8]
    assert chunks(src,mut spans)? == 2usize
    assert spans[0usize] == 8usize && spans[1usize] == 1usize
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
