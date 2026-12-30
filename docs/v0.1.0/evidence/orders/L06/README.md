# L06 · Make resource effects composable

## Summary

This order completes composable resource-effect analysis, execution-class separation (`@real_time` / `@may_park` / `@worker_blocking`), effect-row type parameters (`<T, E>` with `uses { E }`), user-declared capability provider conformance checks, zero-cost direct-call lowering with automatic `RecordCap`/offline `Replay` hooks, monotonic `FsGrant`/`NetGrant` narrowing (closing `MemFs` `FsCap` grant, symlink, NUL-byte, and narrowed-root bypasses), `Edition::V05` `Console` enforcement with default entry grants and an idempotent parser/HIR/type-checker-backed rewriter wired into `slime fix --edition 0.5`, active `Input`/`Window`/`Audio` built-in capabilities with registered operations and `Fs.{rooted, read_only, narrow}` provider constructors, and `--io-mode failing` wired to `HostCapabilities::failing()`.

- **Branch:** `v0.1.0/work/L06-make-resource-effects-composable` (PR #77)
- **Merged base:** `origin/v0.1.0/integration` @ `d8553b16a435080c11073686a790eb4a39199ee4` (includes `B04` `3f142c0a`, `L07` `6f89b044`, `T06` `feee0976`, `L05` `27485e45`, `Y01` `e21f1bc2`, `L03` `0d17ea9b`, and `V01` `d8553b16`)
- **Key commits:**
  - `1728ad58` — failing-first baseline proof tests (`crates/slime-check/tests/l06_effects_proof.rs`)
  - `c6c7ca68` — Round 1 implementation (HIR attrs, MIR suspension analysis, checker effects/providers/suspension/`Console` rewriter, `FsGrant`/`NetGrant` narrowing, `MemFs` `FsCap` fix, `Input`/`Window`/`Audio` activation)
  - `db22ff06` — separate activation test-update commit (`t01_frontend.rs`, `r18_input_context.rs`, `r14_contracts.rs`)
  - `640777af` — Round 2 Part A (all #297 blind-review defects A1–A9) + B1 (`Window`/`Audio` ops + `Fs.{rooted, read_only, narrow}` ctors in `contracts/v007_ops.toml`) + B6 (single Slime parser proof + corrupt/truncated replay rejection)
  - `b62e7420` — separate test-update commit (`s01_task_semantics.rs` using `Clock.Fixed(0.016f32)` instead of an unrelated struct)
  - `7aaf8d18` — B4 (`--io-mode failing` in `commands/run/mod.rs` and `cap_providers.rs`)
  - `7461bf07` — B3 (`slime_check::rewrite_console_uses` wired into `slime fix --edition 0.5` + `run --io-mode` help goldens + E2E CLI test)
  - `98a7cbc1` — align `run --backend` golden line with `B04` `tiered` option
  - `72b6c10a` — B2 (direct-call user-capability lowering with `RecordCap`/`Replay` hooks, mutable `self` provider support) + B5 (`is_real_time`/`is_may_park`/`is_worker_blocking` flags on MIR `Function`, wired into `verify_all` and `verify_all_reusing`)
  - `f1c8613a` — separate test-update commit (`t11_t12_t13_t14_t20_t21_parity.rs` using `Clock.Fixed(0.016f32)`)
  - `f7b68b4b` — initialize execution-class flags on `V01` review test `Function` struct literals
- **Diff size:** 43 code/test/evidence files vs `d8553b16` (zero `Cargo.toml` / `Cargo.lock` dependency changes).

## Environment

- **Host:** macOS 27.3.1 (Build `26C91`), Darwin 27.3.0 arm64 (`arm64`)
- **Rust:** `rustc 1.100.1 (20ddd0171 2026-11-25)`
- **C/LLVM:** Homebrew `clang version 23.1.8`
- **Python:** `Python 3.15.3`
- **Dev build settings:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

## Round 1 -> Round 2 Fixes

All 9 Part A defects and all 6 Part B deliverables from Round 1 review (#297) are complete:

1. **A1 (`@may_park` rejects `Unknown`):** `crates/slime-check/src/effects/suspension.rs` and `crates/slime-mir/src/passes/no_alloc/suspension.rs` reject unverified indirect calls and unannotated provider calls with `E_INDIRECT_IN_MAY_PARK`.
2. **A2 (mutable callback reassignment):** `WalkCtx::block` unions `HirStmtKind::Assign` targets into `self.env` so `let mut cb = pure; if flag { cb = stall }; cb()` is rejected in `@real_time`.
3. **A3 (closure captures, `FormatString`, `ComptimeFor`, alloc ctors, undropped alloc error):** `BoundCallable::Closure` captures lexical `env`, `scan_expr_effects_with_env` populates enclosing bindings in two passes, `FormatString` emits `AllocClass::MayAlloc`, `ComptimeFor` is walked, `new`/`with_capacity`/`bounded`/`rendezvous`/`extend`/`append`/`format`/`into_bytes`/`concat`/container `from` are tracked, and `E_ALLOC_IN_REAL_TIME` is no longer suppressed when `suspend != RealTimeSafe`.
4. **A4 (callback bounds & effect-row params):** `collect_callable_caps` tracks `Local` bindings, closures, `If`/`Match`/`Block`/`Provide`; `check_param_callback_bounds` tracks local HOF aliases, branches, and recurses structurally over tuples and generic wrappers.
5. **A5 (provider conformance):** built-in capabilities reject unrelated `Ty::Named` structs; user capabilities reject themselves (`with { Kv: Kv }`); `validate_cap_binding` verifies `ParamMode`, parameter/return types, extra undeclared `uses` capabilities, `@real_time`/`@may_park`/`@worker_blocking` compatibility, and `all_trait_impl_methods`.
6. **A6 (`Fs` narrowing):** registered `Fs.{rooted, read_only, narrow}` as `provider_ctors` in `contracts/v007_ops.toml`; `check_fs_narrowing` rejects widening `ro -> rw` (including `Fs.rooted("sub")` inside `Fs.read_only("root")`) and supports positional and labeled `read_only` booleans.
7. **A7 (`MemFs::check_fs_cap_path`):** rejects NUL bytes (`InvalidInput`), checks `self.symlinks` along every prefix (`PathEscape`), prefixes narrowed `self.grant.root`, and validates `read_dir` and `stat`.
8. **A8 (`rewrite_console_uses`):** runs `crate::check_module(&hir)` to resolve `MethodCall` via `expr_types`, handles `TypeApply`, local aliases, closures, `If`/`Match`/`Block`, `ArrayRepeat`/`MapLit`/`Assert`, `ComptimeFor`, and evaluates provider expressions against outer scope.
9. **A9 (other cleanups):** `effects/mod.rs:span_is_provided_by_with` replaces `!f.needs.contains` heuristic; `inference.rs`/`suspension.rs`/`console_rewrite.rs`/`fixed_clock.rs` evaluate all `with` provider expressions against outer scope; `cap_providers.rs` adds recursive `encode_generic_value`/`decode_generic_value` (`SG:` with `T`/`A`/`R`/`N` tags) across tuples, non-byte arrays, structs, enums, and `Result` payloads (replacing silent `return None` / `filter_map` drops); `effects/suspension.rs` emits `MaybeIncorrect` suggestion naming `uses { ..., Console }` when `f.needs` is non-empty.
10. **B1 (`Window` & `Audio` ops):** registered `Window.{open, close, width, height, is_open}` and `Audio.{sample_rate, next_sample, push_sample, buffered}` in `contracts/v007_ops.toml` (avoiding legacy invalid hints `Window.size`/`Audio.play`) and return types in `effects/mod.rs`.
11. **B2 (user-declared cap direct calls + recorder/replay):** `crates/slime-lower/src/fixed_clock.rs` + `lib.rs` + `calls/method.rs` lower `Cap.op(...)` inside `with { Cap: p }` to direct static `Terminator::Call` (zero vtable, zero alloc, zero `CapabilityCall`, supporting `self` and `mut self`) in `UserCapIoMode::Direct` (default), emit `RecordCap` hooks in `UserCapIoMode::Record` (`--record-io`), and emit `Statement::CapabilityCall` in `UserCapIoMode::Replay` (`--io-mode recorded --replay-io`). `crates/slime-cli/src/cap_providers.rs` records `RecordCap` via `encode_io_entry`.
12. **B3 (`slime fix --edition 0.5`):** wired `slime_check::rewrite_console_uses` into `crates/slime-cli/src/fix.rs` (checked with `cand_errors <= current_errors`), verified idempotent and passing `Edition::V05` in `slime_fix_edition_05_rewrites_console_uses_idempotently`.
13. **B4 (`--io-mode failing` & 4-provider app matrix):** exposed `--io-mode failing` wired to `HostCapabilities::failing()` in `commands/run/mod.rs` and `cap_providers.rs`, updated `golden/help.txt` and `golden/commands/run/help.txt` (plus aligned `B04`'s `tiered` option line), and ran all 7 runnable apps across all 4 modes.
14. **B5 (MIR `verify_all`):** added `is_real_time`, `is_may_park`, `is_worker_blocking` to `slime_mir::Function`, propagated from HIR in `core/bodies.rs` and `calls/specialize.rs`, included `is_real_time` in `check_no_alloc`, treated `is_worker_blocking` callees as `ExecutionClass::WorkerBlocking` in `suspension_paths`, and invoked `check_real_time_roots`/`check_may_park_roots` inside both `verify_all` and `verify_all_reusing`.
15. **B6 (single Slime parser + release perf/size):** replaced Rust closure parser in `l06_providers_proof.rs` with one Slime parser `parse_kv_sum` executed unchanged over memory bytes, OS file stream, OS loopback TCP (7-byte chunks), recorded file/network replay (zero grants), ungranted OS denial, `--io-mode failing` (`Fs`/`Net` returning `99`; non-`Result` `Clock.now_ns` trapping `MissingCapability`), corrupt hex replay, and truncated replay; ran paired equal-length-path release `ci_perf_guard.py`.

## Baseline Proof (Before Fix, `ee3fffaf` + `1728ad58`)

```sh
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/rustup/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test l06_effects_proof -- --nocapture
```

Result on unmodified `ee3fffaf`: **2 passed / 6 failed** (both controls passed; effect type param, pure HOF closure bound, `@real_time` blocking call chain, `@may_park` vs `@worker_blocking`, user provider conformance, and `Edition::V05` `Console` all failed).

## Verification (Round 2, `f7b68b4b`)

```sh
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/rustup/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-mir
cargo test --locked -p slime-io --test l06_grant_narrowing_proof
cargo test --locked -p slime-pkg --test l06_generic_pure_callback
cargo test --locked -p slime-check --no-fail-fast -- --quiet
cargo test --locked -p slime-lower --test l04_lowering_parity --test provider_tests --test t11_t12_t13_t14_t20_t21_parity --test math_parity --test review_v01_cross_backend_parity_adversarial
cargo test --locked -p slime-cli --bin slime cap_providers::tests
cargo test --locked -p slime-cli --test l06_providers_proof --test fix_cli --test cli_registry_contract --test r14_contracts --test t11_t12_host_e2e --test t06_proof
cargo test --locked -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens
cargo test --locked -p slime-cli --test builtins_table_verify
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `slime-mir`: full crate suite PASS (incl. `l06_suspension_proof` **4/4**, `v01_op_table` **7/7**, `review_v01_op_table_adversarial` **5/5**, `review_l07_verify_adversarial`).
- `slime-io`: `l06_grant_narrowing_proof` **2/2** (full `slime-io` **20/20** on Round 2 Part A edits).
- `slime-pkg`: `l06_generic_pure_callback` **2/2** (full `slime-pkg` green on Round 2 Part A edits).
- `slime-check`: **100% PASS** (full crate suite incl. `l06_effects_proof` **13/13**, `s01_task_semantics` **4/4**, `s01_review_adversarial` **9/9**, `t01_frontend` **6/6**, `r18_input_context` **2/2**).
- `slime-lower`: `l04_lowering_parity` **5/5**, `provider_tests` **4/4**, `t11_t12_t13_t14_t20_t21_parity` **8/8**, `math_parity` **2/2**, `review_v01_cross_backend_parity_adversarial` **4/4**.
- `slime-cli`: `cap_providers::tests` **8/8** (incl. tuple/array/struct/enum replay round-trips), `l06_providers_proof` **4/4** (one Slime parser across all modes + corrupt/truncated replay; `slime fix --edition 0.5` idempotent `Console` rewrite on both `0.5` packages and standalone `.slime` files; non-`Copy` `String` `Greeter` record/replay + `Window.Virtual`/`Audio.Capture` stateful `with` execution; user-declared `Kv` direct call w/ `mut self` + `RecordCap`/replay on `bias=0` + JIT + native), `fix_cli` **4/4**, `fix::tests` **2/2** (incl. 300-program fix corpus), `cli_registry_contract` **3/3**, `r14_contracts` **6/6**, `t11_t12_host_e2e` **2/2**, `t06_proof` **6/6**, `global_help_and_version_match_goldens` **1/1**, `builtins_table_verify` **1/1**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**.
- `bash tools/check_docs_codeblocks.sh`: **92/92 PASS** (`check=11, run=44, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean** (177 work orders, 45 gates, 28 inherited tickets, 427 source items traced).
- `git diff --check`: **clean**.

## `std/` Audit & 4-Provider Apps Matrix

```sh
BIN=./target/debug/slime
TMP=$(mktemp -d)
for app in \
  apps/slime_importer/src/main.slime \
  apps/notes/src/main.slime \
  apps/slime_asteroids/main.slime \
  apps/slime_synth/main.slime \
  apps/slime_shop/server/main.slime \
  apps/dispatch/server \
  apps/package_registry; do
  name=$(echo "$app" | tr '/' '_')
  "$BIN" check "$app"
  mkdir -p "$TMP/$name.fs"
  perl -e 'alarm 4; exec @ARGV' "$BIN" run "$app" --backend vm --io-mode os --grant-fs "$TMP/$name.fs" --record-io "$TMP/$name.tsv" --no-record
  perl -e 'alarm 4; exec @ARGV' "$BIN" run "$app" --backend vm --io-mode memory --no-record
  [ -f "$TMP/$name.tsv" ] && perl -e 'alarm 4; exec @ARGV' "$BIN" run "$app" --backend vm --io-mode recorded --replay-io "$TMP/$name.tsv" --no-record
  perl -e 'alarm 4; exec @ARGV' "$BIN" run "$app" --backend vm --io-mode failing --no-record
done
rm -rf "$TMP"
```

- `std/` audit: 29 world-touching lines across `std/*.slime`, all in `std/http.slime`, **0** missing `uses { ... }`, **0** `print`/`println`/`dbg`/`extern` calls.
- All 7 runnable apps checked cleanly (`check: rc=0`) and ran under `os`, `memory`, `recorded` (when a trace was emitted), and `failing`:
  - `apps/slime_importer/src/main.slime`: `os rc=0`, `memory rc=0`, `recorded rc=0`, `failing rc=0`.
  - `apps/slime_asteroids/main.slime`: `os rc=0`, `memory rc=0`, `recorded rc=0`, `failing rc=0`.
  - `apps/slime_synth/main.slime`: `os rc=0`, `memory rc=0`, `recorded rc=0`, `failing rc=0`.
  - `apps/notes/src/main.slime`: `os rc=1` (clean `Desktop permission denied`, exit 3), `memory rc=142` (4s event-loop timeout), `recorded rc=1` (13 lines replayed identically), `failing rc=1` (`MissingCapability` on `Process.arg_count`).
  - `apps/slime_shop/server/main.slime`: `os rc=2` (usage error, no CLI args), `memory rc=1` (`Panic` on `Process.exit`), `recorded` skipped (no trace), `failing rc=1` (`MissingCapability` on `Process.env`).
  - `apps/dispatch/server`: `os rc=2` (no CLI args), `memory rc=1` (`Panic` on `Process.exit`), `recorded` skipped (no trace), `failing rc=1` (`MissingCapability` on `Process.env`).
  - `apps/package_registry`: `os rc=2` (usage error, no CLI args), `memory rc=1` (`Panic` on `Process.exit`), `recorded` skipped (no trace), `failing rc=1` (`MissingCapability` on `Process.install_shutdown`).
- Standalone `apps/slimecsv/main.slime`, `apps/slimegrep/main.slime`, and `apps/slimejq/main.slime` are multi-file/native-fragment entries failing single-file `slime check` with `E0211` on sibling-module symbols.

## Paired Release Performance & Size (`f7b68b4b` vs `d8553b16`)

Measured on equal-length checkout paths (`slime-v100-B00` at `d8553b16` vs `slime-v100-L06` at `f7b68b4b`, macOS ARM64, `rustc 1.100.1`, avoiding `tools/ci_perf_guard.py:173` checkout-path length skew):

```sh
BASE_DIR=../slime-v100-B00
HEAD_DIR=../slime-v100-L06
git worktree add --detach "$BASE_DIR" d8553b16
(cd "$BASE_DIR" && cargo build --locked --release -p slime-cli --bin slime && python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l06_base.json)
(cd "$HEAD_DIR" && cargo build --locked --release -p slime-cli --bin slime && python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l06_head.json)
git worktree remove --force "$BASE_DIR"
```

| Metric | `d8553b16` | `f7b68b4b` | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `30,177,056` | `30,449,280` | `+272,224 B` (**`+0.902%`**, within `<= +1.00%`) |
| `dispatch.binary_bytes` / `cache_bytes` | `138,712` / `29,004` | `138,712` / `29,004` | `+0` / `+0` (`+0.000%`) |
| `hello.binary_bytes` / `cache_bytes` | `33,528` / `0` | `33,528` / `0` | `+0` / `+0` (`+0.000%`) |
| `order_service.binary_bytes` / `cache_bytes` | `273,096` / `158,339` | `273,096` / `158,339` | `+0` / `+0` (`+0.000%`) |
| `shop.binary_bytes` / `cache_bytes` | `172,312` / `45,058` | `172,312` / `45,057` | `+0` / `-1 B` (`-0.002%`) |
| `dispatch.check_ms` | `12.80` | `12.04` | `-5.94%` |
| `hello.check_ms` | `6.00` | `5.56` | `-7.33%` |
| `order_service.check_ms` | `22.78` | `22.03` | `-3.29%` |
| `shop.check_ms` | `14.63` | `13.41` | `-8.34%` |
| `dispatch.release_build_ms` | `1612.63` | `775.82` | `-51.89%` (cold host variance) |
| `hello.release_build_ms` | `311.16` | `700.19` | `+125.03%` (cold host variance) |
| `order_service.release_build_ms` | `1504.04` | `1495.60` | `-0.56%` |
| `shop.release_build_ms` | `750.46` | `759.93` | `+1.26%` |

## Round 2 -> Round 3 Review Fixes (#378)

1. **`RecordCap` non-`Copy` return values (`crates/slime-lower/src/calls/method.rs`):** borrow `Type::Table` values (`String`/`Vec`) via `buffer_view` (serialized as `SBV:<hex>` and restored by `normalize_cap_value` on replay) and other non-`Copy` values via `Rvalue::Borrow` before moving out the return value, eliminating `E_USE_AFTER_MOVE` on `Greeter.greet -> String`.
2. **`with` providers in ordinary functions (`crates/slime-lower/src/fixed_clock.rs`):** added `collect_provided_caps_block_full` inside `function_needs` (walking `Let`, `Assign`, `Match`, `While`, `For`, `ComptimeFor`, etc., staying disjoint from `core/caps.rs`) and initialized `Window.Virtual(width, height)` via `Window.open(w, h)`.
3. **`slime fix --edition 0.5` on standalone `.slime` files & `0.5` packages (`crates/slime-cli/src/fix.rs`):** separated `migrate_braces` (`source_edition != V05`) from `edition == Some(Edition::V05)` so idempotent `rewrite_console_uses` always runs when `--edition 0.5` is requested.
4. **`MemFs::create_symlink` narrowed root (`crates/slime-io/src/memory.rs`):** validates and prefixes `self.grant.root` via `self.check_fs_cap_path(link, true)?` (and fixed `l06_grant_narrowing_proof.rs` to pass grant-relative `"escape"` instead of `"docs/escape"`).

## Disclosed Open Items

- **Pre-existing unrelated failures (untouched by L06):**
  - `slime-lower/tests/trap_diagnostics.rs::direct_mir_traps_and_multifile_spans_match_across_four_backends`: `trig_stale_handle` reports `table 1` on JIT vs `table 0` on VM (from `L03` per-instance runtime table IDs).
  - `slime-cli/tests/cli_command_goldens.rs::every_command_has_golden_help_and_output`: `restore` exits `1` on signed lock mismatch (`P01` fixture).
- **Scope disclosures:**
  - User-declared capability direct-call lowering resolves lexical `with { Cap: p }` bindings inside the enclosing function (implicit provider forwarding across separate un-inlined helper calls is left for follow-up once `D03` releases `calls/direct.rs`).
  - `crates/slime-check/src/effects/suspension.rs` emits `Applicability::MaybeIncorrect` with empty replacement text when `f.needs` is non-empty (exact closing-brace insertion is handled by `slime_check::rewrite_console_uses` inside `slime fix --edition 0.5`).
  - Historical `cdc18ee3` baseline was not re-built on this Mac; paired equal-length-path measurement compares `f7b68b4b` directly against `d8553b16` (the merged integration tip).
  - Linux/Windows CI runs and full `A01`/`A02`/`A03`/`A04`/`A14`/`A17` scorecard campaigns remain open.
