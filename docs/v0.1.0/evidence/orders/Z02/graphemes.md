# Grapheme and display-width data for Blood ports

At 4086a7b9 the missing record API reported E0211. 5427eade and
403ef06e put the probes in the required binding and shift syntax.
912e0f70 generates a standalone 44,362-byte Slime source with both
notices. The generator checks the pinned source digest. A second
oracle calls the public Blood 0.0.27 width API on every scalar. The
native Slime probe printed all 1,114,112 records, matching the unpacked
table including planes 2, 3 and 14. The bounded VM probe returned 0.
The full comparison took 0.148 s after the scans on Darwin arm64
27.3, Python 3.15.3, LLVM 23.1.8 and Slime 1c9dd188. Native scan
executable 66,536 bytes. Public width transitions SHA-256
`59b5fa3feb2f9be27add786a6f8d725aaf549d2c3b1b533403b7ab78c93f3b82`,
native scan `8caaaed6c55dd00a61b8757ace9ec568dbe84b2deed7d8909fb09905069f00b5`.

Use the local Blood source containing b3b3ac58df3326d9992321c99a4e23195970d8d3
and the corresponding executable. Combined cluster boundaries, terminal
widening, translator integration and performance remain separate work.

```sh
base=target/records
mkdir -p "$base"
p=crates/slime-port/tests
table=crates/slime-port/src/blood/emit/grapheme18.slime
"$BLOOD_BIN" run --offline "$p/width18.blood" >"$base/width.txt"
python3 -B "$p/generate_grapheme18.py" "$BLOOD_SRC" --widths "$base/width.txt"
cat "$table" "$p/grapheme_records.slime" >"$base/probe.slime"
"$SLIME_BIN" run "$base/probe.slime" --no-record
cat "$table" "$p/grapheme_scan.slime" >"$base/scan.slime"
"$SLIME_BIN" build "$base/scan.slime" -o "$base/scan-bin" --target native --release
"$base/scan-bin/scan" >"$base/scan.txt"
python3 -B "$p/generate_grapheme18.py" "$BLOOD_SRC" --widths "$base/width.txt" --scan "$base/scan.txt"
wc -c "$base/scan-bin/scan" "$table"
shasum -a 256 "$base/width.txt" "$base/scan.txt"
```
