# diff_patch

LCS line diff engine and verified patch applier (`@no_alloc`, zero grants, no `trusted`) in pure safe Slime `0.5`.

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `DiffError`, `EditOp` (`Keep`, `Delete`, `Insert`)
- `diff_ids(a: [u64], b: [u64], mut ops: [EditOp]) -> Result<usize, DiffError>`
- `apply_patch_ids(orig: [u64], ops: [EditOp], op_vals: [u64], mut out: [u64]) -> Result<usize, DiffError>` (verifies every `Keep`/`Delete` matches `orig`!)
- `fnv1a_line(line: [u8]) -> u64`
