"""Each backend must report its actual requested payload, including Wasm's i32 lanes."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

SLIME = Path(os.environ["SLIME_BIN"]).resolve()
WASM = """
const m = new WebAssembly.Module(require('fs').readFileSync('out/main.wasm'));
const guest = new WebAssembly.Instance(m).exports;
const result = guest.main();
const trap = new DataView(guest.memory.buffer).getUint32(guest.__slime_trap_code.value, true);
if (trap) throw new Error('trap ' + trap);
console.log(result);
"""


def test_cumulative_bytes():
    case = Path(__file__).with_suffix(".slime").read_text()
    with tempfile.TemporaryDirectory() as work:
        source = Path(work) / "main.slime"
        source.write_text(case + "\npub fn main() -> i32 { observed_bytes() }\n")
        for backend in ["vm", "jit", "native"]:
            run = subprocess.check_output([SLIME, "run", source, "--backend", backend,
                                           "--no-record", "--json"], cwd=work)
            observed = json.loads(run)["result"]
            print(backend, observed)
            assert observed == 1025
        subprocess.run([SLIME, "build", source, "--target", "wasm", "--emit-llvm",
                        "-o", "out"], cwd=work, check=True, stdout=subprocess.DEVNULL)
        wasm = int(subprocess.check_output(["node", "-e", WASM], cwd=work))
        print("wasm", wasm)
        assert wasm == 4100


if __name__ == "__main__":
    test_cumulative_bytes()
