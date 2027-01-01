# Case mapping compatibility for the Blood port

At c8908bee the installed Blood 0.0.27 oracle reported Unicode 18.0.0,
with 3033 scalars having at least one nonidentity mapping. The Slime
probe failed E0211 before 3e9f896c. The generator checks the output
digest and embeds the Unicode notice. This helper is local to translated
packages and does not change Slime's standard Unicode version.

Darwin 27.3 arm64, Python 3.15.3, Node 26.15.1, Slime debug at bf0a8f15.
Use BLOOD_BIN for the pinned binary and SLIME_BIN for the CLI.

```sh
set -e
mkdir -p target
python3 -B crates/slime-port/tests/generate_ucd18.py "$BLOOD_BIN"
"$BLOOD_BIN" run --offline crates/slime-port/tests/unicode18.blood >target/unicode18.txt
cat crates/slime-port/src/blood/emit/ucd18.slime crates/slime-port/tests/ucd18_scan.slime >target/scan.slime
"$SLIME_BIN" run target/scan.slime --no-record --backend native >target/out
tr ' ' '\n' <target/unicode18.txt >target/expected
cmp target/expected target/out
wc -c crates/slime-port/src/blood/emit/ucd18.slime
cat crates/slime-port/src/blood/emit/ucd18.slime crates/slime-port/tests/ucd18_probe.slime >target/case.slime
for engine in vm jit native; do
    "$SLIME_BIN" run target/case.slime --backend "$engine" --no-record
done
"$SLIME_BIN" build target/case.slime --target wasm -o target/wasm
node - <<'JS'
const mod = new WebAssembly.Module(require("fs").readFileSync("target/wasm/case.wasm"));
const api = new WebAssembly.Instance(mod).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);
console.log("wasm",result,trap);
if (result || trap) process.exit(1);
JS
```

All non-surrogate scalars were scanned natively. The full 12132-line
output matched Blood exactly. Targeted probes passed VM, JIT, native
and Wasm, including final sigma, dotted I, sharp S and Deseret. The
generated include is 59382 bytes. Native oracle and comparison under
one second with local caches. Wasm probe 226216 bytes, 17187 gzipped.
Track duplicate string constant storage and cold build size separately.
This verifies simple mappings only. Full Fuzzy parity remains open.
