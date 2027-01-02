# bmp_pixels

Convert a padded 24-bit BMP pixel array into top-down RGB triples.

Pass only the uncompressed BGR pixel array, positive width, a flag
that is true for bottom-up storage and an RGB output buffer. Each input
row includes padding to the next four-byte boundary. Height is inferred.
Returns RGB bytes written. Empty, partial and zero-width images return
`InvalidData`. Short output returns `Capacity`.

```slime
use bmp_pixels.{decode}

test "example" {
    let mut rgb = [0u8; 6]
    let data = [1u8,2u8,3u8,0u8,4u8,5u8,6u8,0u8]
    assert decode(data,1usize,true,mut rgb)? == 6usize
    assert rgb[0usize] == 6u8 && rgb[5usize] == 1u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
