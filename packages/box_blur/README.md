# box_blur

Blur a grayscale byte image using a clipped square window.

Pass packed pixels, row width, radius in pixels, a scratch slice of
at least one u64 per column and the output slice. Edge windows contain
only actual pixels. The mean rounds to nearest with halves up. The
result counts bytes written. Running column sums keep time linear in
image area regardless of radius. Empty images, incomplete rows and
areas above (2^64−1)/256 return `InvalidShape`. Short scratch or output
returns `Capacity`.

```slime
use box_blur.{blur}

test "example" {
    let mut sums = [0u64; 3]
    let mut dst = [0u8; 3]
    assert blur([0u8,90u8,0u8], 3usize, 1usize, mut sums, mut dst)? == 3usize
    assert dst[0usize] == 45u8 && dst[1usize] == 30u8 && dst[2usize] == 45u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
