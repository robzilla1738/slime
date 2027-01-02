# C05 — Helium closure pass on `63495054`

- **Branch:** `v0.1.0/fix/helium-m02-c05` (base `63495054`)
- **Host:** macOS `27.3.1` (`26C91`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Z3 version 5.5.0 - 64 bit`

## Real gaps fixed

1. **TDD failing test (`2fb91953`):** Added `tuple_fieldset_and_hoisted_while_cond_render_runnable_assertions` in `crates/slime-verify/tests/c05_eval_render_fix.rs`, which failed before the fix because replay rendering returned `Err(())` (`contract expression cannot be rendered as a runnable Slime assertion`).
2. **`VExprKind::FieldSet` (`crates/slime-verify/src/eval.rs`):**
   - Rendered numeric tuple updates (`.0`, `.1`, ...) by reconstructing a tuple literal from `src_tmp.k` with element `idx` replaced when `base.ty` is `Ty::Tuple(elems)` with `elems.len() >= 2 && idx < elems.len()`.
   - Writes emitted statements unconditionally to `self.post_stmts` (fixed after review `8b63d084`: `hoist_old` redirects `sub.post_stmts` into `pre_body` before appending to `self.pre_stmts`, so writing directly to `self.pre_stmts` bypassed short-circuit guards and leaked block-local bindings). Same `self.post_stmts` fix applied to `ProbeDist0` and `emit_dec_loop`.
3. **`VStmt::While` (`crates/slime-verify/src/eval.rs`):**
   - When `render_guarded(cond, in_old)` emits hoisted statements `cs`, rendered `while true { <cs> if !(<c>) { break } <b_s> }` instead of returning `Err(())`.

## Verification

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-vm --test m02_autodiff --test m02_vec_mat_index --test helium_review_m02_vec_mat
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-verify --test c05_eval_render_fix --test c05_review_adversarial --test helium_review_c05_render
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --offline --no-deps -p slime-mir -p slime-vm -p slime-verify --all-targets -- -D warnings
```

- `helium_review_m02_vec_mat`: `3 passed; 0 failed` (`0.00s`).
- `m02_autodiff`: `9 passed; 0 failed` (`0.55s`).
- `m02_vec_mat_index`: `2 passed; 0 failed` (`0.00s`).
- `c05_eval_render_fix`: `4 passed; 0 failed; 0 ignored` (`0.00s`), including `tuple_fieldset_and_hoisted_while_cond_render_runnable_assertions`.
- `c05_review_adversarial`: `13 passed; 0 failed; 0 ignored` (`0.18s`).
- `helium_review_c05_render`: `3 passed; 0 failed; 0 ignored` (`0.00s`), including both `old()` `FieldSet` scope/guard regressions.
- `cargo clippy --locked --offline --no-deps -p slime-mir -p slime-vm -p slime-verify --all-targets -- -D warnings`: passed with zero warnings.

## Previously stale ledger notes confirmed already landed on `63495054`

- `map.erase_index` already points directly at `std/map.slime` (`inline_source: None` in `crates/slime-verify/src/targets.rs:280-288`).
- `PostconditionViolated` replay already renders runnable `assert {cond}` statements (`crates/slime-verify/src/eval.rs:2222-2228`).

## Still open

- Full Z3 `slime-verify targets` suite was not re-run in this patch (local host has Z3 `5.5.0`, CI pins Z3 `4.15.4`).
- The ring symbolic-capacity overflow control keeps `replay_confirmed=false` because materializing `18,446,744,071,427,850,226` `i64` elements is impossible in a 64-bit address space (see [README.md](README.md#L24)).
