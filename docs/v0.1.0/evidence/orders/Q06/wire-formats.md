# Ten binary formats

Proof c9c63d4c isolates ten missing-package failures. The prior wire suite is byte-identical to the parent of the batch and both original tests pass. Each separate consumer checks both directions against independent bytes at seven increasing sizes. Commit 9e635a86 adds MIDI quantities, finite EBML sizes, telephony digits, UTF-32, Java modified UTF-8, PCX runs, PBM rows, PNG scanlines, Z85 and binary quoted-printable. Commit 5e0413aa raises both exact inventory assertions after they reported 161 against 151.

macOS 27.3 arm64, Python 3.15.3, optimized 34fcce2f seed as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_wire_consumers.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_wire_formats.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../wire-audit.json
"$SLIME" test packages/z85 --no-record --offline
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
```

The branch audit checked and verified 161 manifests including 155 without grants, 160 imports and 309 tests. Source size at audit was 2,284,250 bytes versus 2,258,852 previously. After simplifying the Z85 character table, its two package tests and the ten README clients plus 70 differential tests passed again (0.36 s for consumers). Both inventory tests passed. Generated catalog 153 top-level packages, book 180,202 bytes.

Independent attacks and documentation clients, full fuzz, cross-target and downgrade proofs, external use, maintainers, 300 packages and 200 without grants remain separate.
