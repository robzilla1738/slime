# rgba_over

Composite foreground over background in straight-alpha RGBA8.

Supply equal-length pixel buffers in RGBA order. The function blends
the supplied channel values without changing colour space. It rounds once
per channel, maps fully transparent results to transparent black and returns
bytes written. Incomplete pixels or unequal lengths return `InvalidShape`.
Short output returns `Capacity`.

```slime
use rgba_over.{over}

test "example" {
    let mut pixel = [0u8; 4]
    assert over([255u8,0u8,0u8,128u8], [0u8,0u8,255u8,255u8], mut pixel)? == 4usize
    assert pixel[0usize] == 128u8 && pixel[2usize] == 127u8 && pixel[3usize] == 255u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
