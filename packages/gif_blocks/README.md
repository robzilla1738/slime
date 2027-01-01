# gif_blocks

Join or split a complete GIF data sub-block sequence.

Pass bytes and an output buffer. `join` strips lengths and the final
zero terminator. `split` emits maximal blocks of 255 bytes and a final
zero. Both return bytes written. Missing or early terminators and truncated
payloads return `InvalidData`. Short output returns `Capacity`.

```slime
use gif_blocks.{join, split}

test "example" {
    let mut bytes = [0u8; 3]
    assert join([1u8,7u8,2u8,8u8,9u8,0u8],mut bytes)? == 3usize
    let mut blocks = [0u8; 5]
    assert split(bytes,mut blocks)? == 5usize && blocks[0usize] == 3u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
