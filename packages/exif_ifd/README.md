# exif_ifd

Locate one tag in the first directory of a classic TIFF or Exif payload.

Start the byte slice at the II or MM marker, after any Exif prefix.
Supply the desired u16 tag. Returns a byte offset relative to that marker
and a byte length. Values up to four bytes reside in the entry, larger
ones at a referenced offset. Validates every directory entry and the
presence of the next-directory pointer. Only classic field types 1–12
are supported. Absent tags return `NotFound`. Invalid bounds, zero
counts and duplicate matches return `InvalidData`.

```slime
use exif_ifd.{locate}

test "example" {
    let src = [73u8,73u8,42u8,0u8,8u8,0u8,0u8,0u8,1u8,0u8,
               18u8,1u8,3u8,0u8,1u8,0u8,0u8,0u8,6u8,0u8,0u8,0u8,0u8,0u8,0u8,0u8]
    let (at,size) = locate(src,274u16)?
    assert size == 2usize && src[at] == 6u8
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
