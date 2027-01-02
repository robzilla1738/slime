"""Binary64 scalar checks with independent host FMA and decimal root oracles."""
import decimal
import json
import math
import os
from pathlib import Path
import random
import struct
import subprocess as sp
import tempfile

ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ["SLIME_BIN"]).resolve()
MASK = 1 << 63
INF = 0x7ff0000000000000
NAN = 0x7ff8000000000000


def bits(x):
    return NAN if math.isnan(x) else int.from_bytes(struct.pack(">d", x), "big")


def number(n):
    return struct.unpack(">d", n.to_bytes(8, "big"))[0]


def cube_root(x):
    if x == 0 or not math.isfinite(x):
        return x
    with decimal.localcontext() as ctx:
        ctx.prec = 100
        d = decimal.Decimal.from_float(abs(x))
        return math.copysign(float(ctx.power(d, decimal.Decimal(1) / 3)), x)


def corpus():
    rng = random.Random(50833)
    end = [0, MASK, 1, 2, 3, MASK+1, (1 << 52)-1, 1 << 52, INF-1, INF, MASK+INF, NAN]
    triples = [(x, bits(0.5), 1) for x in end]
    triples.extend([(0, INF, 0), (INF, INF, MASK+INF), (MASK, bits(3), MASK),
                    (INF-1, bits(2), (INF-1) | MASK), (bits(1+2**-27), bits(1-2**-27), bits(-1))])
    for _ in range(24):
        triples.append(tuple(rng.getrandbits(64) for _ in range(3)))
        a, b = rng.uniform(-2, 2), rng.uniform(-2, 2)
        triples.append((bits(a), bits(b), bits(-a*b)))
    return triples


def probe():
    rows = []
    for x,y,z in corpus():
        try:
            ref = bits(math.fma(number(x), number(y), number(z)))
        except OverflowError:
            ref = INF | ((x ^ y) & MASK)
        except ValueError:
            ref = NAN
        rows.append((x,y,z,ref,bits(cube_root(number(x)))))
    cols = ["let v%d = [%s]" % (i, ", ".join(f"{v}u64" for v in col))
            for i,col in enumerate(zip(*rows))]
    return "\npub fn main() -> i32 {\n" + "\n".join(cols) + """
    for i in 0usize..v0.len() {
        let a = f64.from_bits(v0[i])
        let b = f64.from_bits(v1[i])
        let c = f64.from_bits(v2[i])
        if fused_mul_add_f64(a,b,c).to_bits() != v3[i] { return i.to_i32() + 1i32 }
        if cbrt_f64(a).to_bits() != v4[i] { return i.to_i32() + 101i32 }
    }
    0i32
}
"""


def test_scalar64():
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        source = root / "numbers.slime"
        source.write_text((ROOT / "std/math.slime").read_text() + probe())
        for backend in ("vm","jit","native"):
            data = sp.check_output([SLIME, "run", source, "--backend", backend, "--no-record", "--json"],
                                   cwd=root, timeout=90)
            result = json.loads(data)["result"]
            print(backend, result, flush=True)
            assert result == 0, (backend, result)
        sp.run([SLIME, "build", source, "--target", "wasm", "--out", root / "out"],
               check=True, cwd=root, timeout=90, stdout=sp.DEVNULL)
        js = """const bytes = require('fs').readFileSync('out/numbers.wasm');
const m = new WebAssembly.Instance(new WebAssembly.Module(bytes));
const r = m.exports.main();
console.log('wasm', r);
const trap = new DataView(m.exports.memory.buffer).getUint32(m.exports.__slime_trap_code.value, true);
if (r !== 0 || trap !== 0) process.exit(1);"""
        sp.run(["node", "-e", js], check=True, cwd=root, timeout=15)


if __name__ == "__main__":
    test_scalar64()
