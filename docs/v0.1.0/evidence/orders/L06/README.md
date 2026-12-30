# L06 · Make resource effects composable

## Summary

This order delivers the composable resource-effect analysis, execution-class separation (`@real_time` / `@may_park` / `@worker_blocking`), effect-row type parameters (`<T, E>` with `uses { E }`), user-declared capability provider conformance checks, monotonic `FsGrant`/`NetGrant` narrowing (including closing a `MemFs` `FsCap` grant-bypass bug), `Edition::V05` `Console` effect enforcement with default entry grants and an idempotent parser/HIR-backed edition rewriter, `Input`/`Window`/`Audio` runtime capability activation with stateful offline providers and transcript record/replay support, and a deterministic failing provider (`HostCapabilities::failing`).

- **Branch:** `v0.1.0/work/L06-make-resource-effects-composable`
- **Base:** `origin/v0.1.0/integration` @ `3e798718320501b00275642e2dc64efec7b43c3b` (started from `ee3fffafcf7b79e35bea9ddd997e3460d4535c27`; merged `3e798718` cleanly)
- **Failing-first proof commit:** `1728ad58` (`crates/slime-check/tests/l06_effects_proof.rs`)
- **Production commit:** `c6c7ca68` (21 files, `+3433 / -21`)
- **Separate activation test-update commit:** `db22ff06` (`t01_frontend.rs`, `r18_input_context.rs`, `r14_contracts.rs`)
- **Diff size:** 25 code/test files changed vs `3e798718` (`+3818 / -30` before this evidence doc and final clippy-cleanup commit); zero `Cargo.toml` / `Cargo.lock` dependency changes; zero edits to `L07`, `B04`, `T06`, `L03`, `L05`, or `D03` locked files.

## Environment

- **Host:** macOS 27.3.1 (Build `26C91`), Darwin 27.3.0 arm64 (`arm64`)
- **Rust:** `rustc 1.100.1 (20ddd0171 2026-11-25)`
- **C/LLVM:** Homebrew `clang version 23.1.8`
- **Python:** `Python 3.15.3`
- **Build settings:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

## Changes by Component

1. **HIR execution-class attributes (`crates/slime-hir/src/attrs.rs`)**: added `@real_time` (implies `@no_alloc`), `@may_park`, and `@worker_blocking` on `ValidatedAttrs`, rejecting conflicting combinations with `E0203`.
2. **MIR execution-class and suspension-path analysis (`crates/slime-mir/src/passes/no_alloc/{mod,suspension}.rs`)**: added `ExecutionClass` (`RealTimeSafe < MayPark < WorkerBlocking < Unknown`), `SuspensionPath`, `suspension_paths`, `classify_function_execution`, `check_real_time_roots`, and `check_may_park_roots`, distinguishing cooperative parking (`ChanRecv`/`ChanSend`/`ChanRecvWait`/`ChanSendWait`/`Net.wait`/`Clock.sleep_until_ns`/`TaskScopeRun`/`TaskScopeJoin`/`TaskSpawn`/`ParForReduce`) from worker-thread blocking (`Fs`/`Db`/`Stdio`/`Process`/`Http`/`Tls`/`Desktop`/`Console`/blocking `Net`/`LockAcquire`/`LockWith`/`Print`/`ExternCall`), while keeping non-blocking atomics and `ChanTryRecv`/`ChanTrySendOwned` `RealTimeSafe`.
3. **Checker HOF effect propagation, effect type parameters, provider conformance, and `Console` V05 (`crates/slime-check/src/effects/{mod,inference,providers,suspension}.rs`, `crates/slime-check/src/calls/mod.rs`)**:
   - Instantiates generic effect-row parameters `<..., E>` used in `uses { E }` against callback arguments at each call site (pure callback adds zero capability; `Clock` callback substitutes `E -> Clock`).
   - Enforces pure exported callback bounds (`pub fn pure_hof(cb: fn() -> f32)` rejects `Clock` closures with `E0315`).
   - Propagates `caps`, allocation, and `ExecutionClass` context-sensitively across closures, local aliases, and HOF call chains, emitting `E_BLOCKING_IN_REAL_TIME`, `E_PARK_IN_REAL_TIME`, `E_ALLOC_IN_REAL_TIME`, `E_INDIRECT_IN_REAL_TIME`, and `E_BLOCKING_IN_MAY_PARK` with full call chains.
   - Validates `with { Cap: provider }` conformance for user-declared capabilities (missing op `E0310`, signature mismatch `E0301`) and rejects invalid built-in providers and static `Fs` grant widening (`ro -> rw`, `..`/absolute path escapes).
   - Enforces `Console` on non-entry `pub fn` in `Edition::V05` (with machine-applicable `E0315` fix suggestion), infers `Console` on private helpers, grants `Console` by default to `main` and `test` (including when calling `pub fn ... uses { Console }`), and preserves `Edition::V04` compatibility.
   - Excludes generic effect-row parameter names from lowered MIR `Function.needs` (`crates/slime-lower/src/fixed_clock.rs`) and package Trust Cards (`crates/slime-pkg/src/trust.rs`).
4. **Idempotent `Edition::V05` `Console` rewriter (`crates/slime-check/src/console_rewrite.rs`, re-exported from `crates/slime-check/src/lib.rs`)**: parser/HIR/effect-graph rewriter inserting `uses { Console }` (or appending `, Console` to an existing `uses { ... }` clause) on non-`main` `pub fn` items transitively reaching `print`/`println`/`dbg`/`Console.*`.
5. **Monotonic grant narrowing and `MemFs` `FsCap` fix (`crates/slime-io/src/grant.rs`, `crates/slime-io/src/memory.rs`)**:
   - Added `FsGrant::narrow`, `FsGrant::narrow_with_limits`, and `NetGrant::narrow`, rejecting `Denied -> Rooted`, `ro -> rw`, byte/handle/connection cap increases, DNS enablement, `..`/absolute paths, and symlink escapes.
   - Fixed a real root-cause bypass where `MemFs`'s `FsCap` trait methods (`read`/`write`/`append`/`rename`/`remove`/`mkdir_all`) bypassed `self.grant` (allowing writes on read-only grants and `..` traversal).
6. **All built-in capabilities active + stateful offline providers + failing provider (`contracts/v007_ops.toml`, `crates/slime-cli/src/cap_providers.rs`)**:
   - Activated `Input`, `Window`, and `Audio` (`runtime_active = true`).
   - Added stateful `ScriptedInput`, `VirtualWindow`, and `CaptureAudio` providers across `RealOs`, `Memory`, and `TestSandbox`.
   - Extended transcript codec (`encode_io_entry` / `parse_io_transcript`) with `S3I:` (`i32`), `ST2:` (`(u32, u32)`), and `SBV:` (raw byte arrays) so built-in and user-declared capability values record and replay offline.
   - Added `HostCapabilities::failing()` (`#[cfg(test)]` until `B04` frees `commands/run/mod.rs` for `--io-mode failing`).
7. **Separate activation test-update commit (`db22ff06`)**: updated `crates/slime-check/tests/t01_frontend.rs`, `crates/slime-check/tests/r18_input_context.rs`, and `crates/slime-cli/tests/r14_contracts.rs` solely for the intentional L06 activation of `Input`/`Window`/`Audio`, keeping `Mail`, `Chan`, and missing `uses { Input }` assertions strictly rejecting with `E0315`.

## Baseline Proof (Before Fix, `ee3fffaf` + `1728ad58`)

```sh
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/rustup/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test l06_effects_proof -- --nocapture
```

Result on unmodified `ee3fffaf`: **3 passed / 5 failed** initially, then **2 passed / 6 failed** after adding the `pub fn pure_hof` closure-bound check:
- PASS: `control_direct_private_clock_infers_and_pub_requires_uses`
- PASS: `control_v04_println_needs_no_uses`
- FAIL: `effect_type_param_pure_callback_adds_no_cap_and_clock_propagates` (`E0315: public function pure_entry requires explicit uses { E }`)
- FAIL: `hof_closure_capability_propagates_to_public_caller` (`passing a Clock closure to a pure exported HOF must fail E0315: []`)
- FAIL: `blocking_callback_to_real_time_caller_fails_with_full_call_chain` (`[]`)
- FAIL: `differentiates_may_park_from_worker_blocking_and_real_time` (`[]`)
- FAIL: `user_provider_conformance_rejects_missing_or_mismatched_ops` (`[]`)
- FAIL: `v05_requires_console_effect_on_pub_fn_and_grants_main_by_default` (`[]`)

Additional bugs caught while running L06 tests before fixing:
- `slime-pkg/tests/l06_generic_pure_callback.rs`: failed lowering with `E_MISSING_CAPABILITY: call to __apply_mono_0 requires capabilities {"E"}, caller run has {}` (fixed in `crates/slime-lower/src/fixed_clock.rs`).
- `slime-io/tests/l06_grant_narrowing_proof.rs`: `mem.write("a.txt", b"x")` returned `Ok(())` on a narrowed read-only `FsGrant` (fixed in `crates/slime-io/src/memory.rs`).

## Verification (After Fix)

```sh
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/rustup/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-io --test l06_grant_narrowing_proof -p slime-check --test l06_effects_proof -p slime-mir --test l06_suspension_proof -p slime-pkg --test l06_generic_pure_callback
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l06_providers_proof
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --test t01_frontend --test r18_input_context
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --bin slime cap_providers::tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test r14_contracts --test t11_t12_host_e2e
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test provider_tests --test t11_t12_t13_t14_t20_t21_parity --test l04_lowering_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-io
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration..HEAD
```

Observed results:
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **exit 0** (0 warnings, 0 errors).
- `slime-check/l06_effects_proof`: **8/8 PASS** (`0.00 s`).
- `slime-check` unit tests (`effects::tests` incl. `edition_rewriter_adds_console_effect_idempotently`): **24/24 PASS** (`0.00 s`).
- `slime-check/t01_frontend`: **6/6 PASS** (`0.02 s`); `slime-check/r18_input_context`: **2/2 PASS** (`0.01 s`).
- `slime-check` full suite (pre-`db22ff06`): all suites PASS except the 2 intentionally updated activation tests (`t01_frontend`, `r18_input_context`, both now green).
- `slime-mir/l06_suspension_proof`: **3/3 PASS** (`0.00 s`); `slime-mir` full suite: **100% PASS** (`l01_contracts` 4/4).
- `slime-io/l06_grant_narrowing_proof`: **2/2 PASS** (`0.00 s`); `slime-io` full suite: **20/20 PASS** (`conformance_v007` 7/7, `parity` 4/4, `r19_cedar_readonly_sync` 1/1, `r19_sync_readonly_regression` 1/1, `ticket20_net_security` 5/5, `l06_grant_narrowing_proof` 2/2).
- `slime-pkg/l06_generic_pure_callback`: **2/2 PASS** (`0.02 s`); `slime-pkg` full suite: **100% PASS** (`l01_contracts` 11/11, `t23_pkg_trust` 4/4, `upgrade` 8/8, `std_pruning` 3/3, `std_prune_review_adversarial` 3/3).
- `slime-lower`: `l04_lowering_parity` **5/5**, `provider_tests` **4/4**, `t11_t12_t13_t14_t20_t21_parity` **8/8**.
- `slime-cli`: `cap_providers::tests` **8/8**, `l06_providers_proof` **2/2** (streaming parser across memory, real OS file, real OS loopback TCP, recorded `MemFs`, denied `FsGrant`, in-memory `LoopbackNet`, plus a real `.slime` program across `os`, `recorded`, denied, and `memory`), `r14_contracts` **6/6**, `t11_t12_host_e2e` **2/2**.
- `bash tools/check_docs_codeblocks.sh`: **71/71 PASS** (`check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0`).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean** (177 work orders, 45 gates, 28 inherited tickets, 427 source items traced).
- `git diff --check origin/v0.1.0/integration..HEAD`: **clean**.

## `std/` World-Effect Audit & Apps Matrix

Audit of all `std/*.slime` files:

```sh
python3 -c '
import pathlib, re
hits_total = 0
for p in sorted(pathlib.Path("std").glob("*.slime")):
    for line in p.read_text().splitlines():
        s = line.split("//", 1)[0]
        if re.search(r"\b(?:Fs|Net|Clock|Db|Http|Tls|Process|Stdio|Env|Args|Random|Console|Gpu|Window|Input|Audio|Desktop)\.[a-z_]+|\b(?:println|print|dbg)\s*\(|\bextern\s+\"", s):
            hits_total += 1
print(f"Total world-touching lines in std/: {hits_total}")
'
```

- All 29 world-touching lines across `std/*.slime` live in `std/http.slime`, and **0** functions in `std/` touch the world without declaring `uses { ... }` (0 `print`/`println`/`dbg`/`extern` calls in `std/`).

Apps matrix (debug `target/debug/slime` on macOS ARM64):

```sh
SLIME=target/debug/slime
for f in apps/atlas/atlas.slime apps/fluid/fluid.slime apps/orbit/orbit.slime apps/relay/relay.slime apps/notes/src/notes.slime apps/order_service/src/lib.slime apps/slime_shop/src/lib.slime apps/slime_shop/payments/src/lib.slime apps/slime_editor/highlight.slime apps/slime_importer/src/main.slime apps/slime_physics_widget/lib.slime apps/slime_synth/main.slime apps/slime_asteroids/main.slime apps/slime_studio/core/src/main.slime; do
  "$SLIME" test "$f" --no-record
done
for f in apps/dispatch/server/dispatch.slime apps/notes/src/main.slime apps/order_service/slime_native/src/main.slime apps/package_registry/server.slime apps/relay/native/src/main.slime apps/slime_shop/server/main.slime apps/slime_shop/server/main_tls.slime; do
  "$SLIME" check "$f"
done
"$SLIME" run apps/slime_importer/src/main.slime --backend vm --io-mode os --record-io /tmp/l06_imp.tsv
"$SLIME" run apps/slime_importer/src/main.slime --backend vm --io-mode memory
"$SLIME" run apps/slime_importer/src/main.slime --backend vm --io-mode recorded --replay-io /tmp/l06_imp.tsv
```

- **14/14** standalone testable apps pass `slime test --no-record`.
- **7/7** server/desktop apps pass `slime check` with 0 errors.
- `apps/slime_importer/src/main.slime` runs cleanly across `--io-mode os`, `--io-mode memory`, and `--io-mode recorded`.
- Note: 4 multi-file/native-fragment paths (`apps/dispatch/replay/incident.slime`, `apps/slimecsv/main.slime`, `apps/slimegrep/main.slime`, `apps/slimejq/main.slime`) are not standalone single-file Slime inputs (`E0211` on sibling-module symbols when invoked directly).

## Cost & Size

- Zero new crates or runtime dependencies; zero changes to release codegen paths for programs not using `@real_time`/`@may_park` or user-declared capabilities.
- `Clock.Fixed` remains zero-cost (`Operand::copy_local(delta)` with no `CapabilityCall` or indirect dispatch).
- Release-binary size and timing comparison against `cdc18ee3` were **not** run in this turn (disclosed below).

## Disclosed Open Items / Phase B Hooks

Three tiny wiring hooks are intentionally deferred to avoid colliding with active parallel orders (`L07`, `B04`, `T06`):

1. **`crates/slime-lower/src/calls/method.rs` (held by `L07`)**: runtime direct-call lowering of user-declared `Cap.op(args...)` inside `with { Cap: provider } { ... }` (plus recorder hook emission). Static checking and conformance validation are complete in `crates/slime-check/src/effects/providers.rs`.
2. **`crates/slime-cli/src/fix.rs` & `commands/fix/mod.rs` (held by `T06`)**: wire `slime_check::rewrite_console_uses` into `slime fix --edition 0.5`. The rewriter itself is implemented and tested idempotently in `crates/slime-check/src/console_rewrite.rs`.
3. **`crates/slime-cli/src/commands/run/mod.rs` (held by `B04`)**: expose `--io-mode failing` wired to `HostCapabilities::failing()`. The failing provider is currently unit-tested via `#[cfg(test)]` in `cap_providers.rs`.

Additional unrun items:
- `slime-cli` full workspace test suite beyond the targeted suites above, Linux/Windows CI runs, `cdc18ee3` release-binary size/latency comparison, full `slime_shop`/server app execution under all 4 provider modes, and full `A01`/`A02`/`A03`/`A04`/`A14`/`A17` scorecard campaigns remain open.
- `slime-mir` `Function` struct fields for `@real_time`/`@may_park`/`@worker_blocking` (`slime-mir/src/ops/function.rs`, held by `L07`) are not wired into `verify_all` yet; `check_real_time_roots` and `check_may_park_roots` are tested directly in `slime-mir/tests/l06_suspension_proof.rs`, and HIR checking enforces `@real_time`/`@may_park`/`@worker_blocking` end-to-end in `slime-check`.
