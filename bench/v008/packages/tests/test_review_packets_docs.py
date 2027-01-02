"""Independent clients written using only the packet package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "inet_checksum": ("checksum", """
    assert checksum([255u8,255u8,1u8]) == 0xfeffu16
    assert checksum([255u8,255u8,254u8,255u8,1u8]) == 0u16
    """),
    "vlan_stack": ("tags", """
    let wire = [0u8,0u8,0u8,0u8,0u8,0u8,1u8,1u8,1u8,1u8,1u8,1u8,
                136u8,168u8,240u8,23u8,129u8,0u8,0u8,8u8,134u8,221u8]
    let mut out = [0u16; 2]
    assert tags(wire, mut out)? == 2usize
    assert out[0usize] == 0xf017u16 && out[1usize] == 8u16
    assert tags(wire[0usize..21usize], mut out).is_err()
    """),
    "dhcp_options": ("locate", """
    let mut out = [77usize; 5]
    let wire = [1u8,0u8,0u8,2u8,1u8,1u8,1u8,2u8,0u8,255u8,255u8,2u8]
    assert locate(wire, 1u8, mut out)? == 4usize
    assert out[0usize] == 2usize && out[1usize] == 0usize
    assert out[2usize] == 8usize && out[3usize] == 2usize && out[4usize] == 77usize
    assert locate(wire, 255u8, mut out).is_err()
    """),
    "dns_txt": ("join_text", """
    let mut out = [4u8; 3]
    assert join_text([0u8,2u8,0u8,255u8,0u8], mut out)? == 2usize
    assert out[0usize] == 0u8 && out[1usize] == 255u8
    assert join_text([1u8,9u8,3u8,8u8], mut out).is_err()
    assert out[0usize] == 9u8 && out[1usize] == 255u8 && out[2usize] == 4u8
    """),
    "cidr_cover": ("blocks", """
    let mut out = [1u32; 4]
    assert blocks(0u32, 0xffffffffu32, mut out)? == 2usize
    assert out[0usize] == 0u32 && out[1usize] == 0u32
    assert blocks(0xfffffffdu32, 0xffffffffu32, mut out)? == 4usize
    assert out[0usize] == 0xfffffffdu32 && out[1usize] == 32u32
    assert out[2usize] == 0xfffffffeu32 && out[3usize] == 31u32
    """),
    "ipv6_text": ("compress", """
    let words = [1u16,0u16,0u16,10u16,0u16,0u16,15u16,11u16]
    let mut out = [255u8; 39]
    let expected = "1::a:0:0:f:b"
    assert compress(words, mut out)? == expected.len()
    for i in 0usize..expected.len() { assert out[i] == expected.as_bytes()[i] }
    assert out[expected.len()] == 255u8
    let mut small = [7u8; 6]
    assert compress(words, mut small).is_err()
    for i in 0usize..6usize { assert small[i] == 7u8 }
    """),
    "ip_fragment": ("fragments", """
    let mut out = [0u16; 6]
    assert fragments(101u16, 70u16, mut out)? == 6usize
    assert out[0usize] == 8192u16 && out[1usize] == 68u16
    assert out[2usize] == 8198u16 && out[3usize] == 68u16
    assert out[4usize] == 12u16 && out[5usize] == 25u16
    """),
    "tcp_ack": ("cumulative", """
    let segments = [110u32,8u32,104u32,7u32,120u32,5u32,100u32,6u32]
    assert cumulative(100u32, segments)? == 118u32
    assert cumulative(1u32, [0u32,2u32]).is_err()
    """),
    "mac_text": ("parse_mac", """
    assert parse_mac("00-00-0A-ff-1d-cB")? == 0x0aff1dcbu64
    assert parse_mac("00-00:0A-ff-1d-cB").is_err()
    assert parse_mac("00-00-0A-ff-1d-cB ").is_err()
    """),
    "route_lookup": ("lookup", """
    let routes = [0x0a000000u32,8u32,0x0a000200u32,24u32,0x0a000200u32,24u32]
    assert lookup(0x0a0002ffu32, routes)? == 1usize
    assert lookup(0x0b0002ffu32, routes)? == 3usize
    assert lookup(1u32, [1u32,32u32,1u32,0u32]).is_err()
    """),
}


class PacketDocs(unittest.TestCase):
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
