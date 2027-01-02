# flac_streaminfo

Read FLAC STREAMINFO audio dimensions without decoding samples.

Pass the 34-byte payload alone. Return sample rate in Hz, channel count,
bits per sample and total interchannel sample frames. Zero total means
unknown. Wrong length, inconsistent block or known frame size bounds,
zero sample rate and sample widths below four bits return `InvalidData`.
The MD5 field is not verified.

```slime
use flac_streaminfo.{properties}

test "example" {
    let mut info = [0u8; 34]
    info[1usize] = 32u8
    info[3usize] = 64u8
    info[10usize] = 11u8
    info[11usize] = 184u8
    info[12usize] = 2u8
    info[13usize] = 240u8
    let (rate,ch,bits,n) = properties(info)?
    assert rate == 48000u32 && ch == 2u8 && bits == 16u8 && n == 0u64
}
```

Errors leave output unchanged. No grants, dependencies or trusted code.
Callers own all storage. Slime >=0.0.10, MIT OR Apache-2.0.
Maintainers follow semantic versioning. Replay the local checks with
`slime test . --offline --no-record`. The separate consumer in
`bench/v008/packages/tests/test_media_formats.py` uses Python reference
answers and seed 773109 over eight increasing input sizes.
