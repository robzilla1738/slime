# image_orientation

Normalize packed image bytes using the eight EXIF orientation codes.

Pass source bytes, pixel width, bytes per pixel, orientation and output.
Height is derived from complete rows. Codes 1–4 preserve dimensions and
mean identity, horizontal mirror, half turn and vertical mirror. Codes 5–8
swap dimensions and mean transpose, clockwise quarter turn, anti-diagonal
reflection and counterclockwise quarter turn. The result counts bytes.
Empty or partial images and zero dimensions return `InvalidShape`.
An unknown code returns `InvalidOrientation`, short output `Capacity`.

```slime
use image_orientation.{orient}

test "example" {
    let mut dst = [0u8; 6]
    let data = [1u8,2u8,3u8,4u8,5u8,6u8]
    assert orient(data, 3usize, 1usize, 6u8, mut dst)? == 6usize
    assert dst[0usize] == 4u8 && dst[1usize] == 1u8 && dst[5usize] == 3u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
