"""Packet endpoints, serial wrap, truncation and prefix atomicity."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class PacketReview(unittest.TestCase):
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

    def test_network_order_odd_carry(self):
        self.client("inet_checksum", "checksum", """
    assert checksum([255u8,255u8,255u8,255u8,128u8]) == 0x7fffu16
    assert checksum([255u8,255u8,127u8,255u8,128u8]) == 0u16
""")

    def test_nested_vlan_missing_terminal_type(self):
        self.client("vlan_stack", "tags", """
    let mut out = [11u16; 3]
    let frame = [0u8,0u8,0u8,0u8,0u8,0u8,0u8,0u8,0u8,0u8,0u8,0u8,
                 0x88u8,0xa8u8,0xfau8,0xbcu8,0x81u8,0u8,0u8,2u8,8u8]
    assert tags(frame, mut out).is_err()
    assert out[0usize] == 0xfabcu16 && out[1usize] == 2u16 && out[2usize] == 11u16
""")

    def test_dhcp_padding_and_end_inside_payload(self):
        self.client("dhcp_options", "locate", """
    let mut out = [77usize; 5]
    let options = [0u8,3u8,2u8,0u8,255u8,0u8,3u8,0u8,255u8,3u8,22u8]
    assert locate(options, 3u8, mut out)? == 4usize
    assert out[0usize] == 3usize && out[1usize] == 2usize
    assert out[2usize] == 8usize && out[3usize] == 0usize && out[4usize] == 77usize
    assert locate(options, 255u8, mut out).is_err()
""")

    def test_txt_preserves_binary_prefix(self):
        self.client("dns_txt", "join_text", """
    let mut out = [77u8; 3]
    assert join_text([0u8,2u8,0u8,255u8,0u8,2u8,7u8,6u8], mut out).is_err()
    assert out[0usize] == 0u8 && out[1usize] == 255u8 && out[2usize] == 77u8
    assert join_text([0u8,0u8], mut out)? == 0usize
""")

    def test_highest_network(self):
        self.client("cidr_cover", "blocks", """
    let mut out = [88u32; 6]
    assert blocks(0xfffffff9u32, 0xffffffffu32, mut out)? == 6usize
    assert out[0usize] == 0xfffffff9u32 && out[1usize] == 32u32
    assert out[2usize] == 0xfffffffau32 && out[3usize] == 31u32
    assert out[4usize] == 0xfffffffcu32 && out[5usize] == 30u32
    assert blocks(0u32, 0xffffffffu32, mut out)? == 2usize
    assert out[0usize] == 0u32 && out[1usize] == 0u32
""")

    def test_ipv6_zero_run_tie(self):
        expected = "1::2:0:0:3:4"
        checks = "\n".join(f"assert out[{i}usize] == {ord(c)}u8" for i, c in enumerate(expected))
        self.client("ipv6_text", "compress", f"""
    let mut out = [99u8; {len(expected) + 1}]
    let words = [1u16,0u16,0u16,2u16,0u16,0u16,3u16,4u16]
    assert compress(words, mut out)? == {len(expected)}usize
    {checks}
    assert out[{len(expected)}usize] == 99u8
""")

    def test_final_fragment_not_aligned(self):
        self.client("ip_fragment", "fragments", """
    let mut out = [55u16; 4]
    assert fragments(49u16,69u16,mut out)? == 2usize
    assert out[0usize] == 0u16 && out[1usize] == 69u16
    assert fragments(50u16,69u16,mut out)? == 4usize
    assert out[0usize] == 8192u16 && out[1usize] == 68u16
    assert out[2usize] == 6u16 && out[3usize] == 22u16
    assert fragments(65516u16,65535u16,mut out).is_err()
""")

    def test_wrapped_ack_hole_and_overlapping_backfill(self):
        self.client("tcp_ack", "cumulative", """
    let intervals = [7u32,3u32,4u32,2u32,2u32,3u32,0xffffffffu32,3u32,0xfffffffcu32,4u32]
    assert cumulative(0xfffffffcu32, intervals)? == 6u32
    assert cumulative(0xfffffffcu32, [0xfffffffbu32,1u32]).is_err()
""")

    def test_mac_alternate_separator(self):
        self.client("mac_text", "parse_mac", """
    assert parse_mac("fF-00-01-80-aa-FE")? == 0xff000180aafeu64
    assert parse_mac("fF-00-01-80-aa:FE").is_err()
    assert parse_mac("FF:00:01:80:AA:FE ").is_err()
""")

    def test_route_duplicate_then_invalid_suffix(self):
        self.client("route_lookup", "lookup", """
    let entries = [0u32,0u32,0x80000000u32,1u32,0x80000000u32,1u32]
    assert lookup(0xffffffffu32,entries)? == 1usize
    assert lookup(1u32,[1u32,32u32,2u32,30u32]).is_err()
    assert lookup(0u32,[1u32,32u32])? == 1usize
""")


if __name__ == "__main__":
    unittest.main()
