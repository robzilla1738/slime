"""Independent clients written using only the media format package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "adts_frames": ("payloads", """
    let mut spans = [77usize; 2]
    assert payloads([255u8,241u8,80u8,128u8,1u8,63u8,252u8,11u8],mut spans).is_err()
    assert spans[0usize] == 77usize
    """),
    "bmp_pixels": ("decode", """
    let mut out = [0u8; 6]
    assert decode([0u8,1u8,2u8,3u8,4u8,5u8,254u8,255u8],2usize,false,mut out)? == 6usize
    assert out[0usize] == 2u8 && out[3usize] == 5u8 && out[5usize] == 3u8
    """),
    "cue_lookup": ("active", """
    let mut dst = [8usize; 2]
    assert active([0u32,3u32,3u32,4u32,2u32,4u32],3u32,mut dst)? == 2usize
    assert dst[0usize] == 1usize && dst[1usize] == 2usize
    """),
    "exif_ifd": ("locate", """
    let src = [77u8,77u8,0u8,42u8,0u8,0u8,0u8,8u8,0u8,1u8,1u8,18u8,0u8,3u8,
               0u8,0u8,0u8,1u8,0u8,7u8,0u8,0u8,0u8,0u8,0u8,0u8]
    let (a,b) = locate(src,274u16)?
    assert a == 18usize && b == 2usize && src[a+1usize] == 7u8
    """),
    "flac_streaminfo": ("properties", """
    let mut src = [0u8; 34]
    src[0usize] = 16u8
    src[2usize] = 16u8
    src[10usize] = 10u8
    src[11usize] = 196u8
    src[12usize] = 65u8
    src[13usize] = 255u8
    let (rate,ch,bits,samples) = properties(src)?
    assert rate == 44100u32 && ch == 1u8 && bits == 32u8 && samples == 64424509440u64
    """),
    "frame_table": ("lookup", """
    let mut out = [0usize; 3]
    assert lookup([4294967295u32,2u32],[4294967295u64,4294967295u64,4294967297u64],mut out)? == 3usize
    assert out[0usize] == 1usize && out[1usize] == 1usize && out[2usize] == 2usize
    """),
    "gif_blocks": ("split, join", """
    let mut blocks = [0u8; 259]
    let mut bytes = [0u8; 256]
    assert split([14u8; 256],mut blocks)? == 259usize
    assert blocks[0usize] == 255u8 && blocks[256usize] == 1u8
    assert join(blocks,mut bytes)? == 256usize && bytes[255usize] == 14u8
    """),
    "id3_synchsafe": ("unpack", """
    let mut dst = [0u32; 1]
    assert unpack([127u8; 4],mut dst)? == 1usize && dst[0usize] == 268435455u32
    assert unpack([128u8; 4],mut dst).is_err()
    """),
    "id3v1_fields": ("ranges", """
    let mut tag = [32u8; 128]
    tag[0usize] = 84u8
    tag[1usize] = 65u8
    tag[2usize] = 71u8
    tag[127usize] = 255u8
    let mut out = [99usize; 12]
    assert ranges(tag,mut out)? == 12usize
    assert out[9usize] == 0usize && out[10usize] == 0usize && out[11usize] == 255usize
    """),
    "iff_chunks": ("chunks", """
    let mut out = [7usize; 2]
    assert chunks([65u8,66u8,67u8,68u8,0u8,0u8,0u8,1u8,7u8],mut out).is_err()
    assert out[0usize] == 7usize
    """),
    "midi_status": ("expand", """
    let mut out = [1u8; 8]
    assert expand([144u8,60u8,90u8,62u8,0u8,208u8,17u8],mut out)? == 8usize
    assert out[3usize] == 144u8 && out[6usize] == 208u8 && out[7usize] == 17u8
    """),
    "png_chunks": ("chunks", """
    let mut dst = [7usize; 2]
    assert chunks([0u8,0u8,0u8,0u8,73u8,69u8,78u8,68u8,174u8,66u8,96u8,131u8],mut dst).is_err()
    assert dst[0usize] == 7usize
    """),
    "smpte_bcd": ("frames", """
    let mut out = [0u32; 1]
    assert frames([0x23u8,0x59u8,0x59u8,0x29u8],30u8,mut out)? == 1usize
    assert out[0usize] == 2591999u32
    """),
    "wave_format": ("pcm_format, parse_pcm", """
    let mut fmt = [0u8; 16]
    assert pcm_format(1u16,8000u32,8u16,mut fmt)? == 16usize
    fmt[12usize] = 2u8
    assert parse_pcm(fmt).is_err()
    """),
    "y4m_header": ("parse", """
    let (w,h,n,d) = parse("YUV4MPEG2 F25:1 H4 Cmono W17")?
    assert n == 25u32 && d == 1u32 && w == 17u32 && h == 4u32
    assert parse("YUV4MPEG2 F25:1 H4 W17 W18").is_err()
    """),
}
class FormatDocs(unittest.TestCase):
    def test_external_clients(self):
        for name, (imports, body) in CASES.items():
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                path = Path(folder)
                (path / "src").mkdir()
                manifest = ['[package]', 'name = "edge_client"', 'version = "0.1.0"',
                            'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]',
                            f'{name} = {{ path = "{ROOT / "packages" / name}", capabilities = [] }}']
                (path / "slime.toml").write_text("\n".join(manifest) + "\n")
                source = f'use {name}.{{{imports}}}\n\ntest "edge" {{\n{body}\n}}\n'
                (path / "src/lib.slime").write_text(source)
                result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                         "test", path, "--offline", "--no-record", "--json"],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertEqual(json.loads(result.stdout)["passed"], 1)


if __name__ == "__main__":
    unittest.main()
