"""Independent boundary cases for media format and metadata packages."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class FormatsReview(unittest.TestCase):
    def client(self, package, names, body):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            path = Path(tmp)
            (path / "slime.toml").write_text(f"""
[package]
name = "probe"
edition = "0.5"
version = "0.1.0"
[lib]
path = "client.slime"
[dependencies]
{package} = {{ path = "../packages/{package}", capabilities = [] }}
""")
            (path / "client.slime").write_text(f"""
use {package}.{{{names}}}
test "external" {{
    {body}
}}
""")
            run = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                 cwd=tmp, text=True, capture_output=True, timeout=20)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            result = json.loads(run.stdout)
            self.assertEqual((result["passed"], result["executed"]), (1, 1))

    def test_crc_adts(self):
        self.client("adts_frames", "payloads", """
    let mut spans = [97usize; 2]
    let mut src = [255u8,248u8,48u8,128u8,1u8,95u8,252u8,3u8,7u8,11u8]
    assert payloads(src,mut spans)? == 2usize
    assert spans[0usize] == 9usize && spans[1usize] == 1usize
    src[6usize] = 253u8
    assert payloads(src,mut spans).is_err() && spans[1usize] == 1usize
""")

    def test_row_padding(self):
        self.client("bmp_pixels", "decode", """
    let mut rgb = [7u8;6]
    assert decode([1u8,2u8,3u8,4u8,5u8,6u8,99u8,98u8],2usize,false,mut rgb)? == 6usize
    assert rgb[0usize] == 3u8 && rgb[2usize] == 1u8 && rgb[5usize] == 4u8
""")

    def test_overlapping_cues(self):
        self.client("cue_lookup", "active", """
    let mut out = [8usize;3]
    assert active([3u32,4u32,0u32,3u32,1u32,5u32],3u32,mut out)? == 2usize
    assert out[0usize] == 0usize && out[1usize] == 2usize && out[2usize] == 8usize
""")

    def test_late_bad_ifd(self):
        self.client("exif_ifd", "locate", """
    let mut src = [77u8,77u8,0u8,42u8,0u8,0u8,0u8,8u8,0u8,2u8,
                   1u8,18u8,0u8,3u8,0u8,0u8,0u8,1u8,0u8,8u8,0u8,0u8,
                   1u8,19u8,0u8,1u8,0u8,0u8,0u8,6u8,0u8,0u8,0u8,38u8,
                   0u8,0u8,0u8,0u8,1u8,2u8,3u8,4u8,5u8,6u8]
    let (at,n) = locate(src,274u16)?
    assert at == 18usize && n == 2usize
    src[33usize] = 39u8
    assert locate(src,274u16).is_err()
""")

    def test_flac_wide_count(self):
        self.client("flac_streaminfo", "properties", """
    let mut info = [0u8;34]
    info[1usize] = 16u8
    info[3usize] = 16u8
    info[12usize] = 31u8
    for i in 13usize..18usize { info[i] = 255u8 }
    let (hz,ch,bits,n) = properties(info)?
    assert hz == 1u32 && ch == 8u8 && bits == 32u8 && n == 68719476735u64
""")

    def test_wide_frame_boundaries(self):
        self.client("frame_table", "lookup", """
    let mut ids = [0usize;3]
    assert lookup([4294967295u32,2u32],[4294967295u64,4294967295u64,4294967297u64],mut ids)? == 3usize
    assert ids[0usize] == 1usize && ids[1usize] == 1usize && ids[2usize] == 2usize
""")

    def test_gif_exact_block(self):
        self.client("gif_blocks", "join,split", """
    let mut frames = [0u8;257]
    let mut data = [0u8;255]
    assert split([17u8;255],mut frames)? == 257usize
    assert frames[0usize] == 255u8 && frames[256usize] == 0u8
    assert join(frames,mut data)? == 255usize && data[254usize] == 17u8
""")

    def test_invalid_final_id3(self):
        self.client("id3_synchsafe", "pack,unpack", """
    let mut dst = [1u8;8]
    assert pack([268435455u32,268435456u32],mut dst).is_err()
    assert dst[0usize] == 1u8
    let mut out = [3u32;2]
    dst[7usize] = 128u8
    assert unpack(dst,mut out).is_err() && out[0usize] == 3u32
""")

    def test_false_track(self):
        self.client("id3v1_fields", "ranges", """
    let mut tag = [32u8;128]
    tag[0usize] = 84u8
    tag[1usize] = 65u8
    tag[2usize] = 71u8
    tag[126usize] = 9u8
    let mut dst = [0usize;12]
    assert ranges(tag,mut dst)? == 12usize && dst[9usize] == 30usize && dst[10usize] == 0usize
""")

    def test_missing_iff_pad(self):
        self.client("iff_chunks", "chunks", """
    let mut dst = [77usize;4]
    let data = [1u8,2u8,3u8,4u8,0u8,0u8,0u8,0u8,5u8,6u8,7u8,8u8,0u8,0u8,0u8,1u8,42u8]
    assert chunks(data,mut dst).is_err() && dst[0usize] == 77usize
""")

    def test_interrupted_controls(self):
        self.client("midi_status", "expand", """
    let mut dst = [11u8;6]
    assert expand([176u8,10u8,64u8,11u8,192u8],mut dst).is_err()
    assert dst[0usize] == 11u8
""")

    def test_png_reserved_letter(self):
        import zlib
        data = bytes(4) + b"ABcd" + zlib.crc32(b"ABcd").to_bytes(4,"big")
        body = ",".join(f"{x}u8" for x in data)
        self.client("png_chunks", "chunks", f"""
    let mut dst = [9usize;2]
    assert chunks([{body}],mut dst).is_err() && dst[0usize] == 9usize
""")

    def test_last_roll(self):
        self.client("smpte_bcd", "frames", """
    let mut dst = [0u32;1]
    assert frames([0x23u8,0x59u8,0x59u8,0x29u8],30u8,mut dst)? == 1usize
    assert dst[0usize] == 2591999u32
    assert frames([0x23u8,0x59u8,0x59u8,0x29u8],29u8,mut dst).is_err()
""")

    def test_wave_alignment_limits(self):
        self.client("wave_format", "pcm_format,parse_pcm", """
    let mut dst = [49u8;16]
    assert pcm_format(16384u16,1u32,32u16,mut dst).is_err() && dst[0usize] == 49u8
    assert pcm_format(16383u16,1u32,32u16,mut dst)? == 16usize
    let (ch,rate,bits) = parse_pcm(dst)?
    assert ch == 16383u16 && rate == 1u32 && bits == 32u16
""")

    def test_y4m_duplicate_rate(self):
        self.client("y4m_header", "parse", """
    assert parse("YUV4MPEG2 F30:1 W42 H22 F30:1").is_err()
    let (w,h,n,d) = parse("YUV4MPEG2 F4294967295:7 H22 W42")?
    assert w == 42u32 && h == 22u32 && n == 4294967295u32 && d == 7u32
""")


if __name__ == "__main__":
    unittest.main()
