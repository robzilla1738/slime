# Q06 media formats and playback metadata

Proof 76ea5efe passed the existing delta_frame consumer and failed on
15 absent package manifests. Implementation 14387746 supplies the
versioned libraries, each with a licence, compatibility floor, semantic
versioning policy, executable example and boundary checks. They use
no grants, dependencies or trusted blocks.

| Library | Independent external check |
| --- | --- |
| midi_status | Omit repeated channel status bytes, then recover the complete messages |
| smpte_bcd | Decimal time fields packed through Python hex parsing |
| iff_chunks | Padded big-endian chunk payload ranges |
| bmp_pixels | Reverse row and channel order with varying padding |
| cue_lookup | Overlapping time interval membership |
| frame_table | Binary search on exact cumulative sums including boundaries |
| id3_synchsafe | Both directions of the four-byte 7-bit encoding |
| id3v1_fields | Tagged text field positions, trimmed lengths, track and genre |
| wave_format | Little-endian PCM fields packed by Python struct |
| flac_streaminfo | Bit-packed dimensions including a 36-bit sample count |
| png_chunks | Big-endian records with zlib CRC-32 |
| gif_blocks | Chained and canonical lengths including the zero terminator |
| exif_ifd | Both TIFF byte orders and varying directory sizes |
| y4m_header | Reordered dimensions and frame rates mixed with optional tags |
| adts_frames | Packed MPEG headers with and without CRC fields |

macOS arm64, Slime 0.0.10 release seed 44fc823d and Python 3.15.3.
Set SLIME to the absolute path of the seed before running.

```sh
set -e
for p in midi_status smpte_bcd iff_chunks bmp_pixels cue_lookup frame_table id3_synchsafe id3v1_fields wave_format flac_streaminfo png_chunks gif_blocks exif_ifd y4m_header adts_frames; do
    "$SLIME" test "packages/$p" --offline --no-record --json
done
time SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_media_formats.py
wc -c packages/{midi_status,smpte_bcd,iff_chunks,bmp_pixels,cue_lookup,frame_table,id3_synchsafe,id3v1_fields,wave_format,flac_streaminfo,png_chunks,gif_blocks,exif_ifd,y4m_header,adts_frames}/{README.md,slime.toml,src/lib.slime}
```

30 package tests passed in 0.12 s. The separate clients passed 16
README tests including the control, plus 120 seeded cases in 0.41 s
using seed 773109. Output checks include a sentinel after each expected
buffer. The 15 manifests, README files and libraries total 45,959 bytes.
Independent reviews, combined counts, target and compatibility checks,
guarded cost qualification and outside-project adoption are still open.
