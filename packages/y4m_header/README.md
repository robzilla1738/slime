# y4m_header

Read dimensions and exact frame rate from a YUV4MPEG2 stream header.

Supply one space-separated ASCII header without its line ending.
Width W, height H and frame rate F must each occur exactly once.
Return four positive u32 values in width, height, rate numerator and
rate denominator order. Other printable tokens are ignored. Missing
fields or malformed numbers return `InvalidData`. An integer above the
u32 range returns `Overflow`.

```slime
use y4m_header.{parse}

test "example" {
    let (w,h,n,d) = parse("YUV4MPEG2 W1920 H1080 F30000:1001 Ip C420jpeg")?
    assert w == 1920u32 && h == 1080u32 && n == 30000u32 && d == 1001u32
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
