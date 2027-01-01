"""Use Python's shortest binary64 representation as an independent oracle."""
import os
from pathlib import Path
import random
import struct

ROOT = Path(__file__).resolve().parents[2]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()


def expected(bits):
    value, = struct.unpack(">d", bits.to_bytes(8, "big"))
    text = repr(value)
    if "e" not in text:
        return text
    mantissa, power = text.split("e")
    if int(power) == -5:
        return ("-" if value < 0 else "") + "0.0000" + mantissa.lstrip("-").replace(".", "")
    return f"{mantissa}e{int(power):+d}"


def program():
    rng = random.Random(19992)
    bits = [0, 1, 2, 3, 1 << 63, 0x7fefffffffffffff]
    for base in (1 << 52, 2 << 52, 0x3ff0000000000000, 0x4340000000000000):
        bits.extend(range(base-2,base+3))
    for n in (-310, -140, -6, -5, -4, 0, 15, 16, 17, 135, 308):
        base = int.from_bytes(struct.pack(">d", 10.0**n), "big")
        bits.extend(range(base-1, base+2))
    # Two exact decimal midpoints with opposite choices of last digit.
    for x in (1000000000000000.25, 1000000000000000.75):
        bits.append(int.from_bytes(struct.pack(">d", x), "big"))
    bits.extend(rng.getrandbits(64) for _ in range(128))
    checks = []
    for i, word in enumerate(bits, 1):
        if (word >> 52) & 2047 == 2047:
            continue
        want = expected(word)
        assert int.from_bytes(struct.pack(">d", float(want)), "big") == word
        checks.append(f'    if !exact(f64.from_bits({word}u64), "{want}") {{ return {i}i32 }}')
    fixture = (ROOT / "std/tests/shortest_decimal.slime").read_text()
    helper = fixture[fixture.index("@no_alloc"):fixture.index('test "shortest')]
    print(len(checks), "finite values", flush=True)
    return "use std.io.fmt_f64_shortest\n" + helper + "fn main() -> i32 {\n" + "\n".join(checks) + "\n    0i32\n}"


def test_output():
    import runpy
    harness = runpy.run_path(str(ROOT / "crates/slime-cli/tests/vec_capacity.py"))
    run = harness["test_capacity"]
    run.__globals__["PROGRAM"] = program()
    run()


if __name__ == "__main__":
    test_output()
