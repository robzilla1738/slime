"""Observe actual storage through a generic borrow before and after growth."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

SLIME = Path(os.environ["SLIME_BIN"]).resolve()

PROGRAM = """
@no_alloc
fn room<T>(items: Vec<T>) -> usize {
    items.capacity() - items.len()
}

pub fn main() -> i32 {
    let mut bytes: Vec<u8> = Vec.with_capacity(17usize)
    let before = heap_allocs()
    if room(bytes) != 17usize { return 1i32 }
    for i in 0usize..17usize { bytes.push(i.to_u8()) }
    if room(bytes) != 0usize || heap_allocs() != before { return 2i32 }
    bytes.reserve(80usize)
    let more = bytes.capacity()
    if more < 97usize || room(bytes) != more - 17usize { return 3i32 }
    let grown = heap_allocs()
    if grown <= before { return 4i32 }
    bytes.clear()
    if room(bytes) != more || heap_allocs() != grown { return 5i32 }
    let initial: Vec<u64> = Vec.new()
    if initial.capacity() != 4usize { return 9i32 }
    let mut wide: Vec<u64> = Vec.with_capacity(0usize)
    if wide.capacity() != 0usize { return 6i32 }
    wide.push(42u64)
    if wide.capacity() < 1usize || wide[0usize] != 42u64 { return 7i32 }
    let s = String.from("hello")
    if s.capacity() < s.len() { return 8i32 }
    0i32
}
"""

WASM = """
const mod = new WebAssembly.Module(require('fs').readFileSync('out/main.wasm'));
const api = new WebAssembly.Instance(mod).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);
console.log('wasm', result, trap);
if (result || trap) process.exit(1);
"""


def test_capacity():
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
        source.write_text("fn main() { let a = [0u8; 2]; println(a.capacity()) }")
        invalid = subprocess.run([SLIME, "check", source, "--json"], cwd=work, capture_output=True)
        assert invalid.returncode and b'capacity' in invalid.stdout


if __name__ == "__main__":
    test_capacity()
