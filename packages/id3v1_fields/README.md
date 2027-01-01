# id3v1_fields

Find text fields, track and genre in a 128-byte ID3v1 trailer.

Supply exactly the tag bytes starting with TAG. The first ten usize
outputs are offset and length pairs for title, artist, album, year and
comment. Trailing spaces and NUL bytes are trimmed. Slots 10 and 11
hold the v1.1 track (zero when absent) and raw genre code. Returns 12.
Wrong length or marker returns `InvalidData`. Short output returns
`Capacity`. The text remains in its original byte encoding.

```slime
use id3v1_fields.{ranges}

test "example" {
    let mut tag = [0u8; 128]
    tag[0usize] = 84u8
    tag[1usize] = 65u8
    tag[2usize] = 71u8
    tag[3usize] = 65u8
    tag[126usize] = 9u8
    let mut fields = [0usize; 12]
    assert ranges(tag,mut fields)? == 12usize
    assert fields[1usize] == 1usize && fields[10usize] == 9usize
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
