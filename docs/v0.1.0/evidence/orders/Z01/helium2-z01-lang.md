# Z01 Language & Compiler Fixes (`helium2-z01-lang`)

- **Branch:** `v0.1.0/fix/helium2-z01-lang`
- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Commit:** *(see branch HEAD commit referencing this file)*
- **Host / toolchain:** macOS `27.3.1` (`Darwin 27.3.0 arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, LLVM/Clang/LLD `23.1.8`, Node `v26.15.1`, Python `3.15.3`
- **Runtime line ratchet:** **+0 C runtime lines** (`slime-rt-c 4151 / 8000`; `check_contracts.py` green, 721 exported functions across 11 services)
- **Keywords / parser / editor grammar:** **+0 keywords** (`keywords=36`, `vscode-slime` 46 regexes and `36/36` keywords green)

## Summary of fixes

Closes every language/compiler blocker documented in `docs/v0.1.0/evidence/orders/Z01/helium-z01-slime26.md` lines 168–175 and 190–194 across VM, Cranelift JIT, Native LLVM, and Wasm32:

1. **Pre-bound capturing `Fn` / `FnOnce` and inline/pre-bound `mut f: FnMut` closures**
   - `crates/slime-check/src/checker/expr.rs`, `crates/slime-check/src/closures/mod.rs`: added `borrowed_caps: bool` when checking inline closures passed directly to borrowed `f: Fn(...)` / `mut f: FnMut(...)` parameters so captures are not falsely moved while still enforcing `E0405` on mutable captures inside `Fn`.
   - `crates/slime-lower/src/t10.rs`, `crates/slime-lower/src/t10/closures.rs`, `crates/slime-lower/src/core/expr.rs`, `crates/slime-lower/src/calls/direct.rs`:
     - Added `wrap_callback_as_closure` (supporting `bc.callbacks` with `allow_refs: true` on borrowed call sites and `allow_refs: false` on escaping/owned sites, enforcing `E0405` for mutable capture in `Fn` and `E0323` for escaping borrowed closure envs) and `wrap_func_value_as_closure`.
     - Added `borrow_caps: bool` in `lower_closure_value_inner`, packing `&mut`/`&` for mutable/non-`Copy` captures on synchronous borrowed `Fn`/`FnMut` call args and reborrowing in wrapper `__closure_call_*`.
     - Tracked temporary closure fat-pointer drops (`temp_closure_drops`) in `lower_known_call_instance` and emitted drops immediately after `emit_direct_call`.
     - Marked ref-containing compiler-synthesized `__Env_*` structs in `module.view_structs`.
   - `crates/slime-lower/src/core/bodies.rs`: fixed a pre-existing leak where non-ref `ParamMode::Take` parameters were not registered with `t10::track_owned_local` (VM leak check dropped from `allocs=11 frees=9` to exact balance).
   - `crates/slime-mir/src/passes/verify/mod.rs`: added `is_borrowed_closure_env` permitting `Type::Ref` fields strictly inside non-escaping compiler-synthesized `__Env_*` structs whose `FatPtrMake` has `drop_fn: None` and whose `FatPtr` is used only for borrows or `FatPtrDrop`.

2. **Wasm32 closure linker failure (`__fat_call_0_0_0`)**
   - `crates/slime-cli/src/commands/build/mod.rs:411-422`: root cause was auto-exporting all MIR functions (including compiler-internal `f.intrinsic.is_some()` / `f.extern_c.is_some()` / non-`pub` `__*` helpers emitted as LLVM `internal`) into `wasm_exports` when no interop manifest is present. Fixed by excluding `f.intrinsic.is_some()`, `f.extern_c.is_some()`, and `!f.is_pub && f.name.starts_with("__")` (retaining `!f.name.starts_with("__test_")` and all non-`pub` user functions such as `run_all`).

3. **Thread-safe lazy once-initialized module & block-local storage (`@once const`)**
   - Zero new keywords or C runtime lines; reuses existing attribute + `const` syntax (`@once const NAME: T = expr`) at both module scope and block-local scope. Non-`Copy` types evaluate to `view T` (`Type::Ref { mutable: false, inner: T }`, matching `Shared<T>.get()`); `Copy` types return `T`.
   - `crates/slime-hir/src/{attrs.rs, hir/items.rs, forms/item/registration.rs, forms/item/constants.rs, forms/statement/block_items.rs}`: validates `@once` strictly on `const` items with no arguments (`E0200` otherwise) and skips compile-time const folding / local const registration.
   - `crates/slime-check/src/checker/{items.rs, access.rs, patterns.rs}`: enforces `once_storage_rejection` (`E0330` rejecting views, slices, `str`, raw pointers, `Secret`, `dyn Trait`, closures/fn, non-concrete types, atomics, `Chan`, `Lock`, OS handles, and `@linear`), clears `active_caps`/`cur_ret_ty` for initializer checking, rejects `@once const` in `@gpu` (`E0510`) and match patterns (`E0301`), and returns `Ty::View(cty)` for non-`Copy` reads.
   - `crates/slime-mir/src/{ops/function.rs, ops/table.rs, ops/check.rs, limits/budget.rs, passes/shake.rs, passes/shake/remap.rs, passes/no_alloc/mod.rs, passes/verify/function.rs, semantics/scan.rs, bounds/analyze.rs}`: added `MirIntrinsic::OnceGet { id, init_fn, elem_ty, drop_fn }` (op table slot 64 `"intrinsic.once_get"`), verified with registered diagnostic `E_BAD_INTRINSIC`, rejected inside `@no_alloc` (`E_ALLOC_IN_NO_ALLOC`), and tracked by tree-shaking/budgets/bounds.
   - `crates/slime-lower/src/{t10.rs, core/expr.rs, comptime_eval.rs, comptime_layout.rs, generic_sharing.rs, calls/specialize.rs}`: lowers each `@once const` to reserved `init_fid` and `getter_fid` (terminating lowering on cyclic `@once` so runtime traps cleanly), forbids `OnceGet` in comptime evaluation, hashes/remaps/specializes `init_fn` and `drop_fn`.
   - `crates/slime-vm/src/{vm.rs, calls/intrinsics.rs}`: `once_cells` + `once_initializing` map storing permanent `heap_cells` slots with `TrapCode::Panic` re-entrancy detection.
   - `crates/slime-cranelift/src/{conc.rs, runtime.rs, imports.rs, lower.rs, conc/coro.rs, calls/intrinsics.rs, calls/rt.rs, iter/table.rs, iter/columns.rs}`:
     - `Mutex` + `Condvar` + `ThreadId` init synchronization (`rt_once_begin`, `rt_once_commit`, `rt_once_abort`) with rollback on initializer trap and `TrapCode::Panic` on self-re-entrancy.
     - Fixed a cross-thread non-`Copy` bug caught during live probing (`GREETING.as_bytes()[...]` inside `tasks { spawn }` previously trapped with `StaleHandle (4)` on Cranelift JIT because spawned workers have separate per-host `buffers`/`tables`/`columns` tables). Added `ONCE_HANDLE_BIT` (`1u64 << 62`) and immutable `OnceReadLayer` snapshots via existing `detach_owned_item` + `RowHandles::remap_handles`, cached per host in `host.once_views`, queried read-only in `read_buffer`/`read_table`/`read_columns`, cleared in `reset_for_coro_recycle`, and registered read-only in `host.shadow` as `RegionKind::StaticLiteral`.
   - `crates/slime-llvm/src/{ops/module.rs, calls/intrinsics.rs, calls/task_failure.rs, runtime/conc.rs}`:
     - Native LLVM: atomic `cmpxchg` + `acquire`/`release` + thread-local `@__slime_once_tid` re-entrancy trap + `@sched_yield` (non-Windows), plus exit-time teardown `@__slime_once_destroy` registered in `@llvm.global_dtors` (or called from `@__slime_destroy_default_pool`'s `done:` block when `module_uses_tasks(m)` is true).
     - Wasm32: single-threaded `0/1/2` state machine with re-entrancy trap (`TrapCode::Panic == 5`).

## Verification

### Before (base `64783de0`, documented in `helium-z01-slime26.md`)
- Pre-bound capturing `Fn`: `E0323: a callback with a captured environment cannot become a function pointer`.
- `mut f: FnMut(...)`: `E0323: unsupported expression`.
- Wasm32 closures (`slime build --target web`): `wasm-ld: symbol exported via --export not found: __fat_call_0_0_0`.
- `@once const` / lazy once-init storage: absent (56 `OnceLock<T>` / `static` hits blocking `SLIME-26`).
- Interim probe during development: Cranelift JIT `tasks { spawn }` reading `@once const GREETING: String` via `.as_bytes()[...]` trapped with `StaleHandle (4)` (VM and Native passed); fixed by `ONCE_HANDLE_BIT` / `OnceReadLayer` above.

### After (all green)
- `cargo test --locked --offline -p slime-lower --test helium2_z01_closures`: **2/2 passed** (`3.40s`) — pre-bound capturing `Fn`/`FnOnce`, inline & pre-bound `mut f: FnMut`, synchronous non-`Copy` `String` capture in `Fn`, VM leak check (`alloc_count == free_count`), Cranelift JIT (`VerifyMode::Structural` + `verify_memory: true`), Native LLVM `-O0` ASan/UBSan + `-O2`, Wasm32 in Node, plus negative tests (`E0405` mut capture in `Fn`, `E0323` escaping borrowed local closure).
- `cargo test --locked --offline -p slime-lower --test helium2_z01_once`: **4/4 passed** (`1.27s`) — 4-engine parity (VM ×2, JIT structural+shadow ×2, Native `-O0` ASan/UBSan + `-O2`, Wasm32 ×2), concurrent init (`tasks { spawn }`), VM/JIT/Wasm32 exact `TrapCode::Panic` (`5`) cycle trap, block-local `@once const`, concurrent non-`Copy` `String` + nested `Vec<String>` `.as_bytes()` across `tasks { spawn }` on VM/JIT(structural+shadow)/Native(`-O2` + teardown), `E_ALLOC_IN_NO_ALLOC` inside `@no_alloc`, and 11 negative checks (`E0200`, `E0330`, `E0301`, `E0510`, `E0101`, capability error).
- `cargo test --locked --offline -p slime-syntax --test repo_corpus_roundtrip`: **1/1 passed** (`50.98s`).
- `cargo test --locked --offline -p slime-llvm --test t10_shared_dyn_closures_llvm`: **2/2 passed** (`3.68s`).
- `cargo test --locked --offline -p slime-mir --lib`: **31/31 passed** (`0.09s`).
- `cargo test --locked --offline -p slime-check --lib`: **31/31 passed** (`0.01s`).
- `cargo test --locked --offline -p slime-db --lib`: **13/13 passed** (`0.01s`).
- `cargo test --locked --offline -p slime-cranelift --lib`: **23/23 passed** (`0.01s`).
- Live CLI (`debug/slime`, `182,131,616 B`, SHA-256 `289de19d1ea2b92b4a6c50edcb397e6dedd6f2a33e8a04a667d6171effce577f`; cf. `181,008,448 B` debug baseline in `helium-z01-slime26.md`, `+0.62%`, zero C runtime growth):
  - `closures.slime`: `vm` 1/1 (`1.45 ms`), `jit` 1/1 (`0.31 ms`), `build --target web` **succeeded** (`4,648 B` raw / `1,295 B` gzip, zero `--export not found: __fat_call_*` error), Node `run_all() = 65`.
  - `once.slime`: `vm` 1/1 (`0.73 ms`), `jit` 1/1 (`0.57 ms`), `build --target web` **succeeded** (`2,113 B` raw / `1,103 B` gzip), Node `run_once() = 55`.
  - `once_bytes.slime` (`GREETING.as_bytes()[...]` across `tasks { spawn }` + parent read): `vm` 1/1 (`1.86 ms`), `jit` 1/1 (`0.67 ms`), `native` (`slime run --no-record --backend native`) exit `0` / `455`, `build --target web` **succeeded** (`2,690 B` raw / `1,235 B` gzip), Node `run_conc_bytes_then_parent() = 455`.
- `python3 runtime/contracts/check_contracts.py`: **OK** (`721 exported functions across 11 services; slime-rt-c 4151 / 8000 lines`).
- `python3 tools/spec_facts.py --check`: **OK** (`compiler=0.0.10, keywords=36, stdlib=58, packages=300, cli=52, mcp=16, targets=29, diagnostics=275`).
- `node tools/validate_editor.mjs`: **OK** (`46 regexes, 36/36 keywords, extension.js syntax OK`).
- Strict Clippy (`-D warnings`): **0 warnings / 0 errors** across `slime-hir`, `slime-check`, `slime-mir`, `slime-lower`, `slime-vm`, `slime-cranelift`, `slime-llvm` (`--all-targets`) and `slime-cli --bin slime`.

## Exact commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/../targets/helium2-z01-lang"

cargo test --locked --offline -p slime-lower --test helium2_z01_closures --test helium2_z01_once
cargo test --locked --offline -p slime-syntax --test repo_corpus_roundtrip
cargo test --locked --offline -p slime-llvm --test t10_shared_dyn_closures_llvm
cargo test --locked --offline -p slime-mir --lib
cargo test --locked --offline -p slime-check --lib
cargo test --locked --offline -p slime-db --lib
cargo test --locked --offline -p slime-cranelift --lib
cargo build --locked --offline -p slime-cli --bin slime

cargo clippy --locked --offline -p slime-hir -p slime-check -p slime-mir -p slime-lower -p slime-vm -p slime-cranelift -p slime-llvm --all-targets -- -D warnings
cargo clippy --locked --offline -p slime-cli --bin slime -- -D warnings

python3 runtime/contracts/check_contracts.py
python3 tools/spec_facts.py --check
node tools/validate_editor.mjs
```

## Round 2 review fixes (responding to `rev-gamma` blind suite `e37ed24e`)

Merged `origin/v0.1.0/review/helium2-z01-lang` (`e37ed24e5bc691d3606256bfee7029a8e28de170`) fast-forward verbatim (`crates/slime-lower/tests/test_rev_gamma_blind_z01_lang.rs` untouched).

1. **Generic `@once const` `E0330` bypass (`crates/slime-check/src/checker/items.rs`):** `once_storage_rejection` now validates generic `args` first, keys `visited` on `(DefId, Vec<Ty>)` instead of `DefId` alone, and bounds recursion depth at `64`, rejecting all `(Wrap<i64>, Wrap<Chan<i64> | AtomicU64 | Lock<i64> | str | @linear Token>)` instantiations with `E0330`.
2. **Cranelift JIT `Shared<T>` inside `@once const` (`crates/slime-cranelift/src/{conc.rs, calls/rt.rs, runtime.rs}`):** `snapshot_once_into` recursively extracts `Shared<T>` handles (respecting enum discriminants via `SharedSlot` and aliasing via `seen_shared`) across root values, `Buffer` rows, `HostTable` rows, and `HostColumns` rows, snapshots nested collections into `OnceReadLayer.shared_layers`, publishes `shared_once_layers` on `JitSyncState`, and registers read-only `host.once_views` (keyed by `u64` — `u64::from(cell_id)` for `@once`, `ONCE_HANDLE_BIT | handle` for `Shared`) and `RegionKind::StaticLiteral` shadow entries on `rt_once_begin`, `rt_once_commit`, and `rt_shared_get` (never dropping `Shared<T>` support).
3. **Read-only table/columns paths (`crates/slime-cranelift/src/iter/{table.rs, columns.rs}`):** switched `rt_table_contains` to `host.read_table`, and switched `rt_columns_with_at` when `!is_mut` to `host.read_table` / `host.read_columns`.
4. **MIR `Rvalue::Aggregate` hardening (`crates/slime-mir/src/passes/verify/mod.rs`):** `is_borrowed_closure_env` now tracks `fat_temps` to a fixed point, permitting only exact two-field `FatPtr` struct repacks (`[Field(0), Field(1)]` from a `fat_temp` into a temporary local, which `slime-lower` emits for `FatPtrDrop`) and rejecting every other `Rvalue::Aggregate` containing a `fat_temp`.

### Round 2 verification (all green)
- `cargo test --locked --offline -p slime-lower --test test_rev_gamma_blind_z01_lang`: **10/10 passed** (`1.85s`).
- `cargo test --locked --offline -p slime-lower --test helium2_z01_closures`: **2/2 passed** (`1.71s`).
- `cargo test --locked --offline -p slime-lower --test helium2_z01_once`: **4/4 passed** (`1.29s`).
- `cargo test --locked --offline -p slime-check --lib`: **31/31 passed** (`0.01s`).
- `cargo test --locked --offline -p slime-mir --lib`: **31/31 passed** (`0.09s`).
- `cargo test --locked --offline -p slime-cranelift --lib`: **23/23 passed** (`0.01s`).
- `cargo test --locked --offline -p slime-llvm --test t10_shared_dyn_closures_llvm`: **2/2 passed** (`1.06s`).
- Strict Clippy (`-D warnings`): **0 warnings / 0 errors** across `slime-check`, `slime-mir`, `slime-cranelift`, `slime-lower` (`--all-targets`) and `slime-cli --bin slime`.

## Notes for `slime-migrate` and open items

- **For `z01-migrate` (`OnceLock<T>` mapping):** Rust `static NAME: OnceLock<T> = OnceLock::new();` with constant/pure `get_or_init(|| ...)` maps directly to module-level or block-local `@once const NAME: T = ...` (note non-`Copy` types evaluate as `view T` and cannot be passed to `take`/`mut`, used in match patterns, or read from `@gpu` / `@no_alloc`). A dynamic `.get_or_init(f)` method on a first-class mutable `OnceLock<T>` struct is not added by this change.
- **Closure coercion edge cases still open:** Passing a bare named function into a struct field of type `Fn(...)` (`Handler { cb: add_base }`) still fails `slime-check`'s strict `unify_coerce` (`E0301`) rather than `can_coerce_t10`, and returning a pre-bound capturing `let f = |x| x + k; f` from a function still fails `E0409` (typed `let f: Fn(i32) -> i32 = |x| x + k; f` works).
- **Host / CI coverage:** macOS arm64 only; Linux x86-64 / Windows reruns, release-binary paired size/speed benchmarking against `64783de0`, and full `tools/ci.sh` remain open.
