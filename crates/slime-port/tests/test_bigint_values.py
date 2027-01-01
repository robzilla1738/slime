"""Independent signed arithmetic, conversion and rounding witnesses."""

import json
import os
from pathlib import Path
import random
import struct
import subprocess
import tempfile

EMIT = Path(__file__).resolve().parents[1] / "src" / "blood" / "emit"
TYPES = """
@copy pub enum Ordering { Less, Equal, Greater }
@copy pub struct DivByZero {}
@copy pub struct Malformed { pub at: u64 }
@copy pub struct Overflow {}
"""
VERIFY = """
fn verify(a: str, b: str, plus: str, minus: str, product: str, q: str, r: str,
          left: str, right: str, hex: str, bits: u64) {
    let x = BigInt.parse(a).unwrap()
    let y = BigInt.parse(b).unwrap()
    assert x.to_str().as_str() == a
    assert x.add(y).to_str().as_str() == plus
    assert x.sub(y).to_str().as_str() == minus
    assert x.mul(y).to_str().as_str() == product
    let (z, m) = x.div_rem(y).unwrap()
    assert z.to_str().as_str() == q
    assert m.to_str().as_str() == r
    assert x.shl(67u64).to_str().as_str() == left
    assert x.shr(65u64).to_str().as_str() == right
    assert x.to_str_radix(16u32).as_str() == hex
    assert x.eq(BigInt.parse_radix(hex, 16u32).unwrap())
    assert x.to_f64().to_bits() == bits
}
pub fn main() -> i32 {
    assert BigInt.parse("-0").unwrap().is_zero()
    assert BigInt.parse("-0").unwrap().is_neg() == false
    assert BigInt.parse("-0B1101").unwrap().to_i64_checked().unwrap() == -13i64
    assert BigInt.parse("0x").is_err()
    assert BigInt.parse("+7z").is_err()
    assert BigInt.one().div_rem(BigInt.zero()).is_err()
    assert BigInt.one().shl(64u64).to_u64_checked().is_err()
    assert BigInt.one().shl(63u64).to_i64_checked().is_err()
    assert BigInt.one().neg().shl(63u64).to_i64_checked().unwrap() == -9223372036854775807i64 - 1i64
    assert BigInt.from_i64(-3i64).pow(51u32).to_str().as_str() == "-2153693963075557766310747"
"""
WASM = """
const binary = new WebAssembly.Module(require('fs').readFileSync('out/main.wasm'));
const api = new WebAssembly.Instance(binary).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value, true);
if (result || trap) throw new Error(JSON.stringify({result, trap}));
"""


def cases():
    yield 0, 1
    yield -1, 2
    yield 2**128 - 1, 2**64 - 1
    yield -(2**129 + 37), 2**69 + 17
    yield 2**53 + 1, -(2**53 + 3)
    yield 2**53 + 3, -(2**32 - 1)
    yield 2**1023 - 1, 2**959 + 1
    rng = random.Random(17)
    for _ in range(8):
        yield rng.randrange(-(2**192), 2**192), rng.randrange(1, 2**127)


def example(a, b):
    # Blood signed division truncates toward zero, Python // floors.
    q = abs(a) // abs(b)
    if a * b < 0:
        q = -q
    values = a, b, a + b, a - b, a * b, q, a - q * b, a << 67, a >> 65, format(a, "x")
    args = ", ".join(json.dumps(str(value)) for value in values)
    bits = struct.unpack(">Q", struct.pack(">d", float(a)))[0]
    return f"    verify({args}, {bits}u64)\n"


def test_bigint_values():
    slime = Path(os.environ["SLIME_BIN"]).resolve()
    helpers = "".join((EMIT / name).read_text() for name in ("wide.slime", "bigint.slime"))
    vectors = list(cases())
    calls = "".join(example(*pair) for pair in vectors)
    with tempfile.TemporaryDirectory() as work:
        main = Path(work) / "main.slime"
        main.write_text(TYPES + helpers + VERIFY + calls + "    0i32\n}\n")
        for backend in ("vm", "jit", "native"):
            cmd = [slime, "run", main, "--backend", backend, "--no-record", "--json"]
            result = json.loads(subprocess.check_output(cmd, cwd=work))
            assert result["result"] == 0, result
            print(backend, len(vectors), flush=True)
        subprocess.run(
            [slime, "build", main, "--target", "wasm", "-o", "out"],
            cwd=work, check=True, stdout=subprocess.DEVNULL,
        )
        subprocess.run(["node", "-e", WASM], cwd=work, check=True)
        print("wasm", len(vectors))


if __name__ == "__main__":
    test_bigint_values()
