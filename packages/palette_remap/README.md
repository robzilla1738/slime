# palette_remap

Find the nearest palette entry for each packed RGB8 pixel.

Supply source triples and 1 to 256 palette triples. Squared Euclidean
distance is computed on the given channel values, with ties going to
the earliest swatch. Returns one zero-based index per pixel and the count
written. Malformed triples or palette length return `InvalidShape`.
Short output returns `Capacity`.

```slime
use palette_remap.{indices}

test "example" {
    let mut dst = [0u8; 1]
    let palette = [0u8,0u8,0u8, 255u8,255u8,255u8]
    assert indices([160u8; 3], palette, mut dst)? == 1usize && dst[0usize] == 1u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
