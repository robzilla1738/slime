"""Checked UTF-8 must retain the byte loan without allocating a String."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

SLIME = Path(os.environ["SLIME_BIN"]).resolve()

PROGRAM = """
@no_alloc
fn checked(bytes: [u8]) -> Option<str> from bytes {
    str.view_utf8(bytes)
}

pub fn main() -> i32 {
    let bytes = [255u8, 97u8, 194u8, 162u8, 226u8, 130u8, 172u8, 240u8, 159u8, 146u8, 169u8, 255u8]
    let before = heap_allocs()
    let Some(text) = checked(bytes[1usize..11usize]) else { return 1i32 }
    if text != "a¢€💩" || text.len() != 10usize { return 2i32 }
    if checked(bytes).is_some() || checked(bytes[1usize..10usize]).is_some() { return 3i32 }
    if checked([192u8, 128u8]).is_some() || checked([128u8]).is_some() { return 4i32 }
    if checked([224u8, 159u8, 191u8]).is_some() || checked([237u8, 160u8, 128u8]).is_some() { return 5i32 }
    if checked([240u8, 143u8, 191u8, 191u8]).is_some() || checked([244u8, 144u8, 128u8, 128u8]).is_some() { return 6i32 }
    if checked([244u8, 143u8, 191u8, 191u8]).is_none() || checked([0u8, 127u8]).is_none() { return 7i32 }
    if checked(bytes[0usize..0usize]).is_none() || heap_allocs() != before { return 8i32 }
    0i32
}
"""

INVALID = [
    """fn leak() -> Option<str> {
        let bytes = [97u8, 98u8]
        str.view_utf8(bytes)
    }""",
    """fn main() {
        let mut bytes = [97u8, 98u8]
        let view = str.view_utf8(bytes)
        bytes[0usize] = 255u8
        assert view.is_some()
    }""",
]

WASM = """
const mod = new WebAssembly.Module(require('fs').readFileSync('out/main.wasm'));
const api = new WebAssembly.Instance(mod).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);
console.log('wasm', result, trap);
if (result || trap) process.exit(1);
"""


def test_utf8():
    with tempfile.TemporaryDirectory() as work:
        source = Path(work) / "main.slime"
        source.write_text("fn main() { let v: Vec<u8> = Vec.new(); assert v.len() == 0usize }")
        subprocess.run([SLIME, "run", source, "--no-record"], cwd=work, check=True)
        source.write_text(PROGRAM)
        for engine in ["vm", "jit", "native"]:
            output = subprocess.check_output([SLIME, "run", source, "--no-record",
                                              "--backend", engine, "--json"], cwd=work)
            result = json.loads(output)["result"]
            print(engine, result, flush=True)
            assert result == 0
        subprocess.run([SLIME, "build", source, "--target", "wasm", "-o", "out"],
                       cwd=work, check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["node", "-e", WASM], cwd=work, check=True)
        for snippet, allowed in zip(INVALID, ({"E0409", "E_BORROW_ESCAPE"}, {"E0404", "E_ALIAS_CONFLICT"}), strict=True):
            source.write_text(snippet)
            invalid = subprocess.run([SLIME, "check", source, "--json"], cwd=work, capture_output=True)
            diagnostics = json.loads(invalid.stdout)
            print([d["message"] for d in diagnostics])
            assert invalid.returncode and diagnostics and all(d["code"] in allowed for d in diagnostics)


if __name__ == "__main__":
    test_utf8()
