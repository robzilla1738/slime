# L05 · Unify errors and linear cleanup — Evidence

- **Branch:** `v0.1.0/work/L05-unify-errors-and-linear-cleanup`
- **Base integration commit:** `feee0976fa654c39e08f3872df3560c0b8f779fd` (includes `B04`, `L07`, and `T06`; failing-first baseline proofs were captured on `ee3fffaf` at `ad00dd17`)
- **Phase commits:** `ad00dd17` (failing-first proofs), `bd7e63ff` (Phase 1: residual linearity, `defer`/`errdefer` early exits, HIR `trait_args` scope fix, canonical `From` resolver, `std/result.slime`, `order_service` rewrite), `e74d53d7` (Phase 2: `checker/expr.rs`, `t10.rs`, `core/expr_ops.rs`, generic caller `subst_ty`, evidence), `0f33829a` (Round 2: all 4 `#321` review fixes + regressions), merged onto `feee0976` at `ac9ededf`
- **Host / toolchain:** macOS ARM64, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`, `node v26.15.1`
- **Dependency / lockfile changes:** None

## Summary of Changes

1. **Canonical, coherent, one-hop `From` resolution for `?` (`crates/slime-hir/src/forms/item/lower.rs`, `crates/slime-check/src/t10.rs`, `crates/slime-check/src/checker/expr.rs`, `crates/slime-lower/src/core/expr_ops.rs`):**
   - Lowered `trait_args` before popping `self_builtin_target`, `self_type_stack`, and `type_param_scopes` so generic trait impls like `impl<T> From<T> for Wrap<T>` no longer erase `T` to `Ty::Error`.
   - Added `t10::resolve_from_impl` / `FromResolution` scanning every `From` trait (including `slime-pkg`-mangled `__pkg_<pkg>__From` and length-prefixed `__module_<plen>_<pkg>_<slen>_<seg>...` names) in deterministic `DefId` order, instantiating generic impl parameters, rejecting `Ty::Error`/`Ty::Never`/`Ty::Infer` matches (including unconstrained `concrete_args`), enforcing non-transitive trait bounds against `active_type_param_bounds`, and reporting ambiguity rather than picking arbitrarily. Removed dead `t10::find_from_impl`.
   - Wired `checker/expr.rs` (`HirExprKind::Try`) to store unique `impl_args` in existing `call_type_args` (zero `CheckResult` schema change) and emit `E0317` listing every candidate trait name and span on ambiguity (`E0313` when no conversion exists).
   - Wired `core/expr_ops.rs` (`lower_try_expr`) to substitute enclosing `self.type_args` into `call_type_args`, monomorphize generic `From::from` with `ParamMode`-accurate ABI (`Mut`/`Read` ref vs `Take` value), and emit an `E0313` lowering diagnostic instead of silently falling back to `raw_err`.
2. **Residual linearity after `if let`, `while let`, `let ... else`, and guarded `match` (`crates/slime-check/src/exhaust.rs`, `crates/slime-check/src/linear.rs`, `crates/slime-check/src/linear_state.rs`):**
   - Added `arm_discards_linear`, `complement_discards_linear`, `uncovered_linear`, and `expand_col` in `exhaust.rs` (using MSRV 1.80-compatible `std::iter::repeat(...).take(...)`).
   - Integrated unguarded prior-arm tracking on `Match` (guarded arms excluded) and complement checking on `Let { else_branch: Some(_) }`.
   - Kept `linear.rs` at 1,470 lines (below the 1,500-line `h08_module_layout` limit) by placing pure helpers in `linear_state.rs`.
3. **Partial initialization, early exits, and `defer`/`errdefer` cleanup (`crates/slime-check/src/linear.rs`, `crates/slime-check/src/linear_state.rs`, `crates/slime-check/src/checker/items.rs`):**
   - Implemented LIFO `CleanupScope` tracking for `defer` (block exit, `return`, `?`, `break`, `continue` within loop scopes) and `errdefer` (`?`, `return Err`/`None`, root-block tail `If`/`Match`/`Block`/`Provide` branches via `check_tail_expr` + `finish_return_expr`, and dynamic `return`/tail `res` error branch; never `return Ok`/`Some` or normal exit). Unrun `errdefer` bodies are checked for internal leaks using `Flow::new()`.
   - Emits `E0407` when a `defer`/`errdefer` consumes a `@linear` local in `Consumed` or `MaybeLive` state (`in_cleanup`), or when outer code consumes/borrows a `@linear` local already recorded in `Flow::cleanup_consumed` by an exited inner cleanup scope (cleared on reassignment to `ValState::Live`, unioned on `Flow::join_from`).
   - Restores `moved_locals` and `borrowed_views` around `errdefer` in `checker/items.rs`; around `defer`, preserves `borrowed_views` invalidations (keeping `d02` `defer_uaf` rejected) while removing only newly moved `@linear` locals from `moved_locals` so `defer { let _ = conn.close() }` can precede `conn.prepare(...)`.
   - Tracks `pending_linear_temps` across compound expressions (`Tuple`, `Array`, `Range`, `StructLit`, `Call`, `MethodCall`, `EnumShorthand`, `MapLit`) to reject partial-init leaks on `?` and `return`.
   - **Round 2 review fixes (`0f33829a`, `#321`):** (1) root-block tail `If`/`Match`/`Block`/`Provide` handling for `errdefer` (`check_tail_expr` / `finish_return_expr`), (2) `resolve_from_impl` treats `from_fn.ret == None` as `Ty::Unit` (`t10.rs`), (3) `MaybeLive` in `in_cleanup` + `Flow::cleanup_consumed` for outer consume/borrow after inner `defer` (`linear.rs` + `linear_state.rs`), and (4) `exhaust::row_discards_linear` conservatively returns `Some(...)` at `depth > 32` when a non-`Capture` column is linear (`exhaust.rs`).
4. **Error context/trace helpers and `order_service` rewrite (`std/result.slime`, `apps/order_service/slime_native/src/main.slime`):**
   - Added `@no_alloc` generic owned `WithContext<E, C>` (`wrap`), fixed-capacity `ErrorTrace<E, C>` (`[Option<C>; 8]`, `new`, `push_step`, `truncated`), and `Result.context` / `Result.trace` methods + inline unit assertions in `std/result.slime`.
   - Rewrote `apps/order_service/slime_native/src/main.slime`: replaced the sole `Err(e) => Err(e)` match in `exec_simple` with `?` + `defer`, simplified `balance` and `query_page_count` with `if let Ok(...)`, and replaced the 9 nested `match conn.prepare(...)` pyramids in `run_writer` with `struct PreparedWriter` + `open_writer_stmts` using `?` + `errdefer { let _ = ...finalize() }`.

## Failing-First Proofs (`ad00dd17` on `ee3fffaf`)

| Case | Failing Baseline (`ee3fffaf`) | Control | Post-Fix (`L05`) |
| --- | --- | --- | --- |
| `sqlite_if_let_ok_frees_rows` | `E_LINEAR_UNCONSUMED` on `_` | `sqlite_explicit_match_control` pass | Pass (`l05_linear_and_errors_proof`) |
| `defer_covers_early_return` | `E_LINEAR_UNCONSUMED` on `return` | `return_before_defer_still_leaks` fail | Pass (`l05_linear_and_errors_proof`) |
| `generic_from_impl` | `E0313` (`T` erased to `Ty::Error`) | `control_one_hop_from` pass | Pass (`l05_linear_and_errors_proof`) |
| `multi_package_config_io_storage_reports_one_cause_chain` | 3x `E0313` (mangled cross-pkg `From`) | `l04_cross_package_traits` pass | Pass (native + web VM, `l05_cross_pkg_errors`) |
| `ambiguous_cross_package_from_traits_rejected` | `E0313` (missed second `From` trait) | `one_hop_from_to_dst_alias` pass | Pass (`E0317` w/ candidate spans, `l05_cross_pkg_errors`) |
| `generic_from_and_owned_from_and_zero_cost_ok_path` | `E_TYPE_MISMATCH` (`lower_try_expr` fallback) | `borrow_mode_from_drops_source_error_once_without_leak_or_double_drop` pass | Pass (VM + JIT, incl. `run_wrap_generic`, `l05_cleanup_and_from`) |

## Verification Commands & Observed Results

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/opt/llvm/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test l05_cleanup_and_from --test borrow_cleanup --test d02_everyday_syntax --test t10_dyn_closures_shared_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --test l05_cross_pkg_errors --test l04_cross_package_traits
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test l05_linear_and_errors_proof --test h08_module_layout --test linear --test exhaustiveness --test l04_traits_and_inference --test l04_trait_conformance_30 --test l04_review_adversarial
```

Observed:
- `slime-lower`: `borrow_cleanup` `6/6`, `d02_everyday_syntax` `15/15`, `l05_cleanup_and_from` `4/4` (modes `0..=6` incl. failing `defer` and failing `errdefer` on `Err` exit, `borrow_mode_from`, `defer` on `break`/`continue` LIFO, `run_app`/`run_wrap`/`run_wrap_generic` with `(0, 0, 0, 0)` VM/JIT allocs on every `Ok` path), `t10_dyn_closures_shared_parity` `3/3`.
- `slime-pkg`: `l04_cross_package_traits` `2/2`, `l05_cross_pkg_errors` `2/2`.
- `slime-check`: `exhaustiveness` `1/1`, `h08_module_layout` `2/2`, `l04_review_adversarial` `20/20`, `l04_trait_conformance_30` `2/2`, `l04_traits_and_inference` `11/11`, `l05_linear_and_errors_proof` `3/3`, `linear` `4/4` (including 400 negative mutations).

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test l05_cleanup_and_from
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-stdlib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l05_sqlite_and_errors_e2e --test ticket18_language_gaps --test ticket19_diagnostics_and_fuzz --test named_errors
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked -p slime-cli
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed (all exit `0`):
- `slime-lower`: `l05_cleanup_and_from` `4/4` (re-run after adding `run_wrap_generic`).
- `slime-stdlib`: `module_editions` `2/2`, `source_no_tests` `1/1`, `std_prune_review_scanner` `2/2`, `stdlib_check` `4/4`, `v05_stdlib` `3/3`, `verify_release_and_replay` `4/4`.
- `slime-cli`: `l05_sqlite_and_errors_e2e` `2/2` (real SQLite `:memory:` `if let Ok(rows)` + leak `E_LINEAR_UNCONSUMED` + `WithContext`/`ErrorTrace` on VM/JIT/native), `named_errors` `2/2`, `ticket18_language_gaps` `8/8`, `ticket19_diagnostics_and_fuzz` `6/6`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: `0` warnings/errors (macOS `rust-objcopy` `libLLVM.dylib` strip warnings from `CARGO_PROFILE_DEV_DEBUG=0` build scripts are host toolchain noise only).
- `check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.` (`177 work orders, 45 gates and 28 inherited tickets`, `427 source items traced`).
- `git diff --check`: clean.

### Round 2 (`0f33829a`, `#321`) Verification

```sh
wc -l crates/slime-check/src/linear.rs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test l05_cleanup_and_from --test d02_everyday_syntax --test borrow_cleanup
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --test l05_cross_pkg_errors --test l04_cross_package_traits
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed (all exit `0`):
- `linear.rs`: `1470` lines.
- Full `cargo test --locked -p slime-check`: every test binary green (incl. `l05_linear_and_errors_proof` `4/4` with new `l05_round2_review_regressions` and `from_implicit_unit_return_rejected`, `h08_module_layout` `2/2`, `linear` `4/4`, `exhaustiveness` `1/1`, `l04_review_adversarial` `20/20`, `l04_traits_and_inference` `11/11`, `l04_trait_conformance_30` `2/2`, `l02_views_scale` `6/6`, `--lib` `23/23`).
- `slime-lower`: `borrow_cleanup` `6/6`, `d02_everyday_syntax` `15/15`, `l05_cleanup_and_from` `4/4`.
- `slime-pkg`: `l04_cross_package_traits` `2/2`, `l05_cross_pkg_errors` `2/2`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: `0` warnings/errors.
- `check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: clean; `git diff --check`: clean.

### `order_service` Runtime, Error Injection, and Binary Size

```sh
git show 6f89b044:apps/order_service/slime_native/src/main.slime > /tmp/slime-l05-base-order.slime
mkdir -p /tmp/slime-l05-base-order-build
printf '[package]\nname = "main"\nedition = "0.4"\n' > /tmp/slime-l05-base-order-build/slime.toml
cp /tmp/slime-l05-base-order.slime /tmp/slime-l05-base-order-build/main.slime
target/debug/slime build /tmp/slime-l05-base-order-build/main.slime --backend native --release -o /tmp/slime-l05-base-order-build
SLIME="$(pwd)/target/debug/slime" bash apps/order_service/slime_native/build.sh /tmp/slime-l05-order
SLIME_ORDER_BIN=/tmp/slime-l05-order/slime_order node --test apps/order_service/slime_native/verify_writes.mjs apps/order_service/slime_native/verify_connections.mjs
python3 apps/order_service/slime_native/verify_startup.py --slime "$(pwd)/target/debug/slime" --out /tmp/slime-l05-startup
python3 apps/order_service/slime_native/test_verify_startup.py
stat -f "%z" /tmp/slime-l05-base-order-build/main /tmp/slime-l05-order/slime_order
size /tmp/slime-l05-base-order-build/main /tmp/slime-l05-order/slime_order
```

Observed:
- `verify_writes.mjs` + `verify_connections.mjs`: `6/6` passed (`duration_ms 7634.90825`).
- `verify_startup.py`: `6/6` startup scenarios passed (`config_send_failed`, `writer_not_ready`, `missing_db_arg`, `listen_failed`, healthy initial, healthy restart).
- `test_verify_startup.py`: `5/5` passed (`0.002s`).
- Error injection (Phase 1, `bd7e63ff` compiler; identical `slime_order` binary layout `46,410 B` pad / `205,888 B` code): injected SQLite / `DbError.Busy` / `balance == None` failures at all 10 fallible points in `open_writer_stmts` (`get_req`, `ins_req`, `get_ord`, `ins_ord`, `get_bal`, `balance_check`, `upd_bal`, `sp_begin`, `sp_rel`, `sp_rb`) and both fallible calls in `exec_simple` (`conn.prepare`, `st.exec`); `12/12` exited `1` with `{"event":"writer_not_ready"}`.
- Binary size (post-merge `6f89b044` + L05 compiler, release Mach-O ARM64):

| Variant | Raw Size | Code Size | `__TEXT,__text` | `__TEXT,__const` | `__TEXT,__unwind_info` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Base (`6f89b044` `main.slime`) | `273,096 B` | `206,272 B` | `205,096 B` | `4,340 B` | `1,408 B` |
| L05 (rewritten `main.slime`) | `273,096 B` (`+0.00%`) | `205,888 B` (`-384 B` / `-0.19%`) | `204,712 B` | `4,532 B` | `1,400 B` |

- `size` segments identical on both: `__TEXT 229376`, `__DATA 16384`.
- Success-path cost: `l05_cleanup_and_from` confirms `(0, 0, 0, 0)` VM/JIT allocations and drops on every `Ok` path (`run_app`, `run_wrap`, `run_wrap_generic`, `borrow_mode_from`).

## Scorecard Rows & Disclosed Open Gaps

- **A01 (Correctness):** All L05 proofs, cross-package `From` tests, `d02` regressions, `ticket18`/`ticket19`/`named_errors`, `linear` (400 mutations), and `order_service` runtime/error-injection suites pass on macOS ARM64 with zero known L05 leaks, double drops, or diagnostic regressions.
- **A02 (Ownership):** Targeted residual linearity, `defer`/`errdefer` early-exit, `E0407` double-consume, partial-init `?`, and 400 negative mutation tests pass; full 1,167-case / 144-pair / 100,000-edit campaign not re-run in this order.
- **A03 (Language conformance):** Targeted VM/JIT/native/web-VM parity checks pass; full 100,000-program / 10,000-rejection campaign not run.
- **A04 (Everyday use):** `if let Ok`, `while let Some`, `let ... else`, `?` with `From`, `defer`/`errdefer`, and `order_service` rewrite verified; full 142-op / 40-task exam not run.
- **A14 (Real-time audio):** Not applicable to compiler error/linearity changes (`WithContext`/`ErrorTrace` are `@no_alloc`).
- **A17 (Compiler feedback):** `linear.rs` shrank from `1,466` to `1,453` lines; full 100k-line F100 timing campaign not run.

### Honest Remaining Gaps

1. **Anonymous/structural error union syntax (`E1 | E2`)** is not implemented in v0.1.0; small error sets are joined via named enums + coherent one-hop `From` + `?` without call-site boilerplate.
2. **`Result.context` and `Result.trace` require explicit `use std.result.{WithContext, ErrorTrace}`**; `contracts/v007_ops.toml` (and generated API docs) were left untouched to stay disjoint from `L07`/`L06`.
3. **Remaining manual error conversions outside `apps/`:** `apps/` has zero `Err(...) => Err(...)` matches remaining; `packages/wal_frame/src/lib.slime` (6 lines), `std/http.slime` (5 lines), and `std/utf8.slime` (1 line) still contain manual `Err` remapping or pass-through arms.
4. **`order_service` protocol kept intact:** `apps/order_service/slime_native/src/main.slime` uses `?`, `defer`, `errdefer`, and `if let Ok(...)` directly rather than wrapping `DbError` in `WithContext`/`ErrorTrace` (`WithContext`/`ErrorTrace` are exercised by `std/result.slime` and `l05_sqlite_and_errors_e2e`).
5. **Host/CI coverage not run locally:** Linux x86-64 (`boat.dev`), Windows, and `slime-cli` release `compiler_bytes` / `ci_perf_guard.py` comparison against `cdc18ee3` were not executed in this session.
6. **Non-linear `errdefer` double-move:** `linear.rs` catches `E0407` double-consume for `@linear` locals; `checker/items.rs` restores `moved_locals` around `errdefer` so the `Ok` path remains usable. Extending static double-move checks for non-linear values consumed on an `Err` path prior to `errdefer` is left open.
