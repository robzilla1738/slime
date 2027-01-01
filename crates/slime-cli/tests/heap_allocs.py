"""Read real heap activity without granting a capability or forcing allocations."""
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

SLIME = Path(os.environ["SLIME_BIN"]).resolve()

PROBE = """
@no_alloc
fn snapshot() -> u64 { heap_allocs() }

fn fill(mut data: Vec<u32>, n: usize) {
    if n == 0usize { return }
    data.reserve(n)
    for i in 0usize..n { data.push(i.to_u32()) }
}

pub fn main() -> i32 {
    let mut data: Vec<u32> = []
    let before = snapshot()
    fill(mut data, 0usize)
    if snapshot() != before { return 1i32 }
    fill(mut data, 17usize)
    if snapshot() != before + 1u64 { return 2i32 }
    if data[16usize] != 16u32 { return 3i32 }
    data.reserve(1024usize)
    if snapshot() != before + 2u64 { return 4i32 }
    data.push(71u32)
    if snapshot() != before + 2u64 { return 5i32 }
    if data[17usize] != 71u32 { return 6i32 }
    0i32
}
"""
WASM = """
const m = new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync('out/main.wasm')));
const result = m.exports.main();
const trap = new DataView(m.exports.memory.buffer).getUint32(m.exports.__slime_trap_code.value, true);
console.log('wasm', result, trap);
if (result || trap) process.exit(1);
"""


def test_heap_allocs():
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        source = root / 'main.slime'
        source.write_text('fn heap_allocs() -> u64 { 7u64 }\npub fn main() -> i32 { (heap_allocs() - 7u64).to_i32() }')
        result = sp.check_output([SLIME, 'run', source, '--backend', 'vm', '--no-record', '--json'], cwd=root)
        assert json.loads(result)['result'] == 0
        print('ordinary function control passed', flush=True)
        source.write_text(PROBE)
        for backend in ('vm', 'jit', 'native'):
            result = sp.check_output([SLIME, 'run', source, '--backend', backend, '--no-record', '--json'],
                                     cwd=root, timeout=90)
            code = json.loads(result)['result']
            print(backend, code, flush=True)
            assert code == 0
        sp.run([SLIME, 'build', source, '--target', 'wasm', '--out', 'out'],
               cwd=root, check=True, timeout=90, stdout=sp.DEVNULL)
        sp.run(['node', '-e', WASM], cwd=root, check=True, timeout=20)
        source.write_text('pub fn main() -> u64 { heap_allocs(1u64) }')
        invalid = sp.run([SLIME, 'check', source, '--json'], cwd=root, capture_output=True)
        assert invalid.returncode and b'E0309' in invalid.stdout


if __name__ == '__main__':
    test_heap_allocs()
