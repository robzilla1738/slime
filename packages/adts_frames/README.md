# adts_frames

Find AAC payloads in adjacent ADTS frames.

Supply one or more complete frames or an empty byte slice. The reader
accepts MPEG-2 and MPEG-4, one raw block per frame and frequency indices
0–12. It skips the optional CRC without verifying it. Returns usize
elements written as payload offset and length pairs. Header errors,
unsupported layouts, empty payloads or truncation return `InvalidData`.
Short output returns `Capacity`.

```slime
use adts_frames.{payloads}

test "example" {
    let src = [255u8,241u8,80u8,128u8,1u8,31u8,252u8,9u8]
    let mut spans = [0usize; 2]
    assert payloads(src,mut spans)? == 2usize
    assert spans[0usize] == 7usize && spans[1usize] == 1usize
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
