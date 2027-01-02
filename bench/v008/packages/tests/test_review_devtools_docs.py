"""Independent clients written using only the developer package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "adler32": ("checksum, update", """
    let p = "Wikipedia".as_bytes()
    assert checksum(p) == 300286872u32
    assert update(update(1u32,p[0usize..3usize]),p[3usize..9usize]) == checksum(p)
    """),
    "byte_dump": ("row", """
    let mut buf = [0u8; 77]
    assert row(4294967295u32,[32u8,126u8,127u8],mut buf)? == 64usize
    assert buf[0usize] == 102u8 && buf[10usize] == 50u8
    assert buf[60usize] == 32u8 && buf[61usize] == 126u8 && buf[62usize] == 46u8
    assert row(0u32,[1u8;17],mut buf).is_err()
    """),
    "csi_filter": ("strip", """
    let mut out = [0u8; 2]
    assert strip([27u8,55u8,27u8,91u8,63u8,50u8,32u8,104u8],mut out)? == 2usize
    assert out[0usize] == 27u8 && out[1usize] == 55u8
    assert strip([27u8,91u8,32u8,52u8,109u8],mut out).is_err()
    """),
    "git_object": ("header, parse_header", """
    let mut out = [0u8; 28]
    assert header("commit".as_bytes(),18446744073709551615u64,mut out)? == 28usize
    let (k,size) = parse_header(out)?
    assert k == 6usize && size == 18446744073709551615u64
    assert parse_header([116u8,97u8,103u8,32u8,48u8,48u8,0u8]).is_err()
    """),
    "intel_hex": ("encode, decode", """
    let mut row = [0u8; 15]
    let mut out = [0u8; 2]
    assert encode(65535u32,[0u8,1u8],mut row).is_err()
    let (address,n) = decode(":02fffe00ab5501".as_bytes(), mut out)?
    assert address == 65534u32 && n == 2usize && out[0usize] == 171u8 && out[1usize] == 85u8
    """),
    "json_pointer": ("escape, unescape", """
    let mut out = [0u8; 3]
    assert escape("~1".as_bytes(),mut out)? == 3usize
    assert out[1usize] == 48u8
    assert unescape("~01".as_bytes(),mut out)? == 2usize
    assert out[0usize] == 126u8 && out[1usize] == 49u8
    assert unescape("/".as_bytes(),mut out).is_err()
    """),
    "shell_quote": ("quote", """
    let mut out = [0u8; 10]
    assert quote([39u8,39u8],mut out)? == 10usize
    assert out[2usize] == 92u8 && out[6usize] == 92u8
    assert quote([39u8,0u8],mut out).is_err()
    """),
    "source_vlq": ("encode, decode", """
    let mut out = [0u8; 7]
    assert decode("B".as_bytes())? == -2147483647i32 - 1i32
    assert encode(-2147483647i32,mut out)? == 7usize
    assert decode("//////D".as_bytes())? == -2147483647i32
    assert decode("gA".as_bytes()).is_err()
    """),
    "unix_mode": ("format_mode, parse_mode", """
    let mut out = [0u8; 10]
    assert parse_mode("--S--S--T".as_bytes())? == 3584u32
    assert format_mode(3584u32,mut out)? == 9usize
    assert out[8usize] == 84u8 && out[9usize] == 0u8
    assert format_mode(4096u32, mut out).is_err()
    """),
    "xml_escape": ("escape", """
    let mut out = [0u8; 13]
    assert escape([195u8,169u8,39u8,38u8],mut out)? == 13usize
    assert out[1usize] == 169u8 && out[3usize] == 97u8 && out[12usize] == 59u8
    assert escape([39u8;3],mut out).is_err()
    """),
}


class DeveloperDocs(unittest.TestCase):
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
