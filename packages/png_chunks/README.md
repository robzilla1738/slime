# png_chunks

Verify PNG chunk names and CRCs while finding payload byte ranges.

Supply a sequence of complete chunks without the PNG signature. Lengths
are limited to 31 bits. Names must be ASCII letters with uppercase third
letter. CRC-32 covers type and payload. Returns usize elements written
as payload offset and length pairs. Invalid chunks return `InvalidData`,
short output `Capacity`. Chunk order and image semantics are external.

```slime
use png_chunks.{chunks}

test "example" {
    let mut spans = [0usize; 2]
    let end = [0u8,0u8,0u8,0u8,73u8,69u8,78u8,68u8,174u8,66u8,96u8,130u8]
    assert chunks(end,mut spans)? == 2usize
    assert spans[0usize] == 8usize && spans[1usize] == 0usize
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
