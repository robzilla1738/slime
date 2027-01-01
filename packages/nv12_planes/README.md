# nv12_planes

Repack one tightly packed 8-bit 4:2:0 frame between I420 and NV12.

Pass the frame, luma width and height, then output. Chroma width and
height each round up to half the corresponding luma dimension. I420
stores Y, U and V separately. NV12 stores Y then alternating U and V.
Both functions return bytes written. Zero dimensions or mismatched
input length return `InvalidShape`. Short output returns `Capacity`.

```slime
use nv12_planes.{to_nv12, to_i420}

test "example" {
    let mut nv12 = [0u8; 7]
    let mut planar = [0u8; 7]
    let data = [1u8,2u8,3u8,10u8,11u8,20u8,21u8]
    assert to_nv12(data, 3usize, 1usize, mut nv12)? == 7usize
    assert nv12[4usize] == 20u8
    to_i420(nv12, 3usize, 1usize, mut planar)?
    assert planar[4usize] == 11u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_consumers.py` uses Python reference
answers and seed 972131 over eight increasing input sizes.
