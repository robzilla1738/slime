# M02 — Helium closure pass on `63495054`

- **Branch:** `v0.1.0/fix/helium-m02-c05` (base `63495054`)
- **Host:** macOS `27.3.1` (`26C91`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`

## Real live bug fixed

On `63495054`, `slime-vm`'s `m02_autodiff::fifty_diverse_mir_programs_match_finite_differences` failed on `__ad_vjp_p47_mat4_vec4` with `vm error: expected array or slice` at `crates/slime-vm/src/patterns/places.rs:144` via `index_target` (`places.rs:65`), because `index_target` called `slice_window` unconditionally even though `step_read`/`step_ref`/`step_mut` already support `RefStep::Index` on `Vec2`/`Vec3`/`Vec4`/`Mat4`.

**Fix (`crates/slime-vm/src/patterns/places.rs:65-78`):** Replaced the unconditional `slice_window` call inside `index_target` with `self.inspect_target(...)`, returning `Ok(None)` for `Value::Array(_) | Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Mat4(_)` while keeping `slice_window` strict for iteration callers and keeping `"expected array or slice"` for non-indexable scalars.

**Regression test:** `crates/slime-vm/tests/m02_vec_mat_index.rs` (`vec_and_mat4_index_reads_and_traps_oob`, `scalar_index_still_rejected`).

**File-overlap note:** `crates/slime-vm/src/patterns/places.rs` also carries an unrelated PR #455 hunk on `build-prov-perf`; our edit is confined to `index_target` lines 65-78.

## Verification

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-vm --test m02_autodiff --test m02_vec_mat_index -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --offline --no-deps -p slime-mir -p slime-vm -p slime-verify --all-targets -- -D warnings
```

- `m02_autodiff`: `9 passed; 0 failed; 0 ignored` (`0.57s`), including `fifty_diverse_mir_programs_match_finite_differences` (which failed before this fix).
  - `M02_COST poly_deg6: primal_steps=13 rev_steps=30 step_ratio=2.31x wall_ratio=2.17x`
  - `M02_COST projectile_50: primal_steps=1066 rev_steps=2772 step_ratio=2.60x wall_ratio=2.93x`
  - `M02_COST projectile_100: primal_steps=2116 rev_steps=5472 step_ratio=2.59x wall_ratio=2.88x`
- `m02_vec_mat_index`: `2 passed; 0 failed; 0 ignored` (`0.00s`).
- Baseline `m02_scalar_fields`, `m02_scalar_guards`, `m02_scalar_intrinsics`, `m02_scalar_math`, `m02_scalar_paths`, `m02_short_loop`, `m02_static_series` also passed on `63495054` before the fix.
- `cargo clippy --locked --offline --no-deps -p slime-mir -p slime-vm -p slime-verify --all-targets -- -D warnings`: passed with zero warnings.

## Previously stale ledger notes confirmed already landed on `63495054`

- `lp02_proj15_cp512` VM step ratio is already `2.909×` (`957 / 329`, see [README.md](README.md#L15)).
- `rev_term_shadows` terminator scan is already present in `crates/slime-mir/src/autodiff/reverse/checkpoint_borrow.rs:27,342-362`.
- Multi-loop / nested-loop budget planner is already present in `crates/slime-mir/src/autodiff/reverse/checkpoint_multi.rs`.

## Still open

- Five tiny scalar VM step misses remain unchanged under strict IEEE-754 without dedicated ops: `u11_abs` (`3.500×`), `u12_asin` (`4.000×`), `u13_acos` (`4.000×`), `b05_pow` (`5.500×`), `b06_atan2` (`6.500×`) (see [README.md](README.md#L9-L13)).
- Paired release wall-clock medians on the shared host remain above `3.0×` for `LP02` (`3.305×`) and `LP03` (`3.255×`) (see [README.md](README.md#L63-L64)); quiet-host timing qualification remains open.
