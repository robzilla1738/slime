# B05 · Workflow & `shipped_total_bytes` check (already closed in `512bb392`)

Re-checked B05 on `63495054`; no edits to `.github/workflows/`, `tools/size_attribution.py`, or `crates/` were needed.

- `.github/workflows/b05-size-diff.yml` (87 lines, LF, `contents: read`, `pull_request` trigger, no `SLIME_PERF_OVERRIDE`) was already added in `512bb392`.
- Conditional `-lm` gating (`llvm_ir_needs_libm`) was already landed in `2fd3847f` and `512bb392` (`crates/slime-llvm/src/driver.rs:1119,1327`, `crates/slime-cli/src/cartridge.rs`, `crates/slime-cli/src/commands/build/mod.rs`).
- `tools/size_attribution.py` already emits `shipped_sidecar_bytes` and `shipped_total_bytes` across `hello`, `samples`, `examples`, and `apps` (checked by `crates/slime-cli/tests/b05_libm_and_sweep.rs`).
- `docs/v0.1.0/evidence/orders/B05/sweep.json` already records `slime_asteroids` with `raw_bytes=29696`, `shipped_sidecar_bytes=16932`, `shipped_total_bytes=46628`, `unassigned_bytes=0`.

## Verification

macOS arm64 (Darwin 27.3), Python 3.15.3, base `63495054`.

```sh
python3 -B -m py_compile tools/size_attribution.py
python3 -B -c 'import json; d=json.load(open("docs/v0.1.0/evidence/orders/B05/sweep.json")); ast=[a for a in d["apps"] if a["name"]=="slime_asteroids"][0]; print(ast["raw_bytes"], ast["shipped_sidecar_bytes"], ast["shipped_total_bytes"], ast["unassigned_bytes"])'
```

- Output: `29696 16932 46628 0` (exit 0).
- Note: `docs/v0.1.0/evidence/orders/B05/README.md:133,136` contains stale pre-`512bb392` prose claiming `-lm` is unconditional and PR size-diff workflow wiring is absent.
- Still open: quiet-host cross-OS size/perf CI and compiler-level ICF/cold-path splitting items outside B05 scope.
