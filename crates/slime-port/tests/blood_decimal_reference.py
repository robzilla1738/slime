"""Check migrated decimal syntax against Rust's direct f32 and f64 parsers."""
import json
import os
from pathlib import Path
import random
import subprocess as sp
import tempfile

REFERENCE = """
fn main() {
    for input in std::io::stdin().lines() {
        let text = input.expect("stdin");
        let x = text.parse::<f32>().expect("binary32");
        let y = text.parse::<f64>().expect("binary64");
        let a = if x.is_infinite() { f32::INFINITY } else { x };
        let b = if y.is_infinite() { f64::INFINITY } else { y };
        println!("{} {}", a.to_bits(), b.to_bits());
    }
}
"""
WASM = """
const bytes = require("fs").readFileSync("out/numbers.wasm");
const m = new WebAssembly.Instance(new WebAssembly.Module(bytes));
const code = m.exports.main();
const trap = new DataView(m.exports.memory.buffer).getUint32(m.exports.__slime_trap_code.value, true);
console.log("wasm", code, trap);
if (code || trap) process.exit(1);
"""


def corpus():
    rng = random.Random(47082)
    halfway = "1.00000000000000011102230246251565404236316680908203125"
    cases = ["+.5", "-.0", "3e+2", "1e308", "-1e-4000", "1e309",
             "7.038531e-26", "1.0000001788139343", "-3.4028235677973366e38",
             "3.4028235677973367e38", halfway, halfway + "0" * 800 + "1",
             "2.4703282292062328e-324", "7.0064923216240854e-46",
             "1000000000000000e-22", "1.7976931348623157e308"]
    for exponent in [-330, -320, -290, -49, -46, -43, -38, -10, 0, 6, 27, 38, 200, 307]:
        for digits in [6, 16, 40]:
            cases.append(f"-{rng.randrange(1, 10)}.{rng.randrange(10**digits):0{digits}}e{exponent}")
    return cases


def source(values, answers):
    rows = [line.split() for line in answers.splitlines()]
    assert len(rows) == len(values)
    inputs = ", ".join(json.dumps(text) for text in values)
    narrow = ", ".join(x+"u32" for x, _ in rows)
    wide = ", ".join(y+"u64" for _, y in rows)
    return f"""use std.io.{{parse_signed_f32_slice, parse_signed_decimal_slice}}
pub fn main() -> i32 {{
    let texts = [{inputs}]
    let single = [{narrow}]
    let double = [{wide}]
    for i in 0usize..texts.len() {{
        let data = texts[i].as_bytes()
        let a = match parse_signed_f32_slice(data, 0usize, data.len()) {{
            Ok(x) => x.to_bits(),
            Err(e) => if e.kind == .Overflow {{ 0x7f800000u32 }} else {{ 0xffffffffu32 }},
        }}
        let b = match parse_signed_decimal_slice(data, 0usize, data.len()) {{
            Ok(x) => x.to_bits(),
            Err(e) => if e.kind == .Overflow {{ 0x7ff0000000000000u64 }} else {{ 0xffffffffffffffffu64 }},
        }}
        if a != single[i] {{ return i.to_i32() + 1i32 }}
        if b != double[i] {{ return i.to_i32() + 101i32 }}
    }}
    0i32
}}
"""


def test_decimal_reference():
    slime = Path(os.environ['SLIME_BIN']).resolve()
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        (root / 'reference.rs').write_text(REFERENCE)
        sp.run(['rustc', '--edition=2021', 'reference.rs'], cwd=root, check=True)
        values = corpus()
        oracle = root / ('reference.exe' if os.name == 'nt' else 'reference')
        answers = sp.check_output([oracle], input="\n".join(values), text=True)
        (root / "numbers.slime").write_text(source(values, answers))
        for backend in ('vm', 'jit', 'native'):
            raw = sp.check_output([slime, 'run', 'numbers.slime', '--backend', backend, '--no-record', '--json'],
                                  cwd=root, timeout=90)
            result = json.loads(raw)['result']
            print(backend, len(values), result, flush=True)
            assert result == 0, (backend, result, values[result % 100 - 1])
        sp.run([slime, "build", "numbers.slime", "--target", "wasm", "--out", "out"],
               check=True, cwd=root, timeout=90, stdout=sp.DEVNULL)
        sp.run(["node", "-e", WASM], check=True, cwd=root, timeout=20)


if __name__ == '__main__':
    test_decimal_reference()
