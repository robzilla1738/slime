# Helium 3 — Z01 Language & Stdlib (`z01-lang-v3`)

- **Branch:** `v0.1.0/fix/helium3-z01-lang-v3`
- **Base SHA:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Machine:** `Darwin arm64` (27.3.0, Apple Silicon)
- **Tools:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang 23.1.8`, `Node v26.15.1`, `Python 3.15.3`
- **C runtime delta:** `+0` lines (`git diff runtime/` empty; `slime-rt-c 4151 / 8000 lines`)
- **Keywords delta:** `+0` (`keywords=36`)
- **Coordinator rulings applied (`#588`, `#602`):**
  - Deliverable 2 Option A: keep `E0330` enforced on `Shared<Lock<T>>` (preserving spec `02-memory-and-tables.md:692` and `l03_*` tests); make `Lock<T>` directly shareable via refcounted `.clone()`, `.ref_count()`, generic-return `.with(|mut v| -> R ...)`, `.get()` (`Copy` `T`), and `.set(val)` (dropping old value outside lock).
  - `crates/slime-verify/src/targets.rs`: inlined pre-fix unguarded `chunked_ready` into `control_fail.http_chunked_ready_overflow` and added live `parser.http_chunked_ready_guarded` proof reading `std/http.slime`.
  - `crates/slime-cli/src/native_reuse.rs`: added `once_lock_structs` and `copy_env_vtables` to the exhaustive `Module` hash `fields!` macro.

## Deliverables

1. **Dynamic `OnceLock<T>` surface API**
   - `BuiltinSym::OnceLock`, `Ty::OnceLock(Box<Ty>)`, `Module::once_lock_structs`, and 8 MIR intrinsics (`OnceLockNew`, `OnceLockClone`, `OnceLockDrop`, `OnceLockIsInit`, `OnceLockBegin`, `OnceLockCommit`, `OnceLockAbort`, `OnceLockRead`, slots 69..=76 in `INTRINSIC_TABLE`).
   - Works as local, struct field (`Parser { file, empty: OnceLock<Token>, label: OnceLock<String> }`), `OnceLock.clone()`, cycle-free `Shared<OnceLock<T>>` (rejecting `Shared`/`Weak`/`OnceLock`/`Lock`/`Chan`/`Atomic*`/`Closure`/`Fn`/`DynTrait`/`BoxDyn`/`MutView`/`MutPtr`/`BuiltinHandle`/`WaitEvent`/`Infer` with `E0330`), and `@once const OnceLock<T>`.
   - Thread-safe monotonic init across VM, Cranelift JIT (`DynOnceRegistry` + `Condvar` + `OnceReadLayer` + `initializing_once_locks` unwind), LLVM Native (`{ i64 state, i64 refcount, payload }`, `@__slime_once_tid` CAS + `sched_yield`, `@__slime_task_push_cleanup`/`@__slime_once_abort_cb` unwind), and Wasm32 (inline trap code `5` on re-entrancy).
   - Fixed pre-existing Cranelift JIT shadow-memory bug in `crates/slime-cranelift/src/calls/rt.rs:377`: `rt_shared_get` previously skipped `register_once_view` when `layer` was `None`, causing `OutOfBounds` on `Shared<OnceLock<i32>>.get()` under `verify_memory: true`.

2. **`Lock<T>` ergonomics (Option A, `#588`)**
   - Added `LockClone` (66), `LockRefCount` (67), `LockSet` (68); changed `LockDrop` (35) to `{ elem_ty: Type, drop_fn: Option<FuncId> }` and `LockWith` (34) to generic return `-> R`.
   - `lock_hdr_bytes` set to `48` on all LLVM targets (`LOCK_HDR_BYTES_NATIVE = 48`) with refcount at offset `40..48`.
   - Old value dropped via `drop_fn` on `LockSet` overwrite and final `LockDrop` across VM, Cranelift JIT (released lock before invoking `drop_fn`, shadow-registered temp buffer), and LLVM Native/Wasm32.

3. **Closure & `Fn`/`FnMut`/`FnOnce` completeness**
   - Struct-field fn/closure coercion (`Handler { cb: add_five }`, `BoxHandler { cb: Box.new(add_five) }`) in `slime-check/src/checker/access.rs`, `slime-check/src/calls/methods.rs`, and `slime-lower/src/t10/closures.rs`.
   - Untyped closure return/escape (`let f = |x| x + k; f` returning `Fn` / `Box<Fn>`): checked `can_coerce_t10` in `slime-check/src/checker/{items,expr}.rs` and checked `&fn_ret_ty` (instead of `ret_ty`) in `slime-check/src/layout/aliases.rs:802`.
   - `Copy`-closure `.clone()` (`FatPtrClone` slot 65, `Module::copy_env_vtables` for stored `Fn`/`FnMut`; snapshot copy for non-ref `Copy` `bc.callbacks` in `core/expr.rs`). `FnOnce.clone()` rejected `E0301`; non-`Copy` / ref-capture closure `.clone()` traps `TrapCode::Panic` (or rejects lowering).
   - Fixed `#545` note (a): value-consuming `FnOnce` (`consume_env_by_val` in `t10/closures.rs`) unpacks owned captures into `wbc.owned_scopes` and skips `vt.drop_fn` in `FatPtrCall` when `wants_ref == false` (retaining `drop_fn` for uncalled loser drops).
   - Fixed `#545` note (b): added `Self::Box(_)` to `Ty::read_by_reference` (`slime-check/src/ty.rs:722`), fixing `E_USE_AFTER_MOVE` when calling a non-`take` `fn(cb: Box<Fn>)` parameter multiple times in the caller.

4. **`std/http.slime:1113` `chunked_ready` overflow fix (`#486`)**
   - Guarded `if pos > n { return true }`, `let rem = n - pos`, `if rem < 2usize { return false }`, `while n - t > 3usize`, and `if rem < 2usize || sz > rem - 2usize { return false }`.
   - Negative control `control_fail.http_chunked_ready_overflow` retains the pre-fix unguarded source verbatim; live proof `parser.http_chunked_ready_guarded` checks live `std/http.slime`.

## Verification Commands & Results

```sh
cargo test --locked --offline -p slime-lower --test helium3_z01_lang_v3 -- --nocapture
cargo test --locked --offline -p slime-mir --test v01_op_table --test g11_proof_realtime --test g11_review_realtime_mir_adversarial
cargo test --locked --offline -p slime-lower --test h09_split_guard --test helium2_z01_closures --test helium2_z01_once --test test_rev_gamma_blind_z01_lang --test d03_review_runtime_adversarial --test test_rev_delta_blind_consolidate --test test_rev_beta_blind_fix_lsan --test t10_dyn_closures_shared_parity
cargo test --locked --offline -p slime-cranelift --lib
cargo test --locked --offline -p slime-cranelift --test t12b_concurrency_jit --test s04_direct_lock --test s04_lock_callback --test s04_discard --test s04_nested --test c04_jit_containment
cargo test --locked --offline -p slime-llvm --test h10_split_layout --test t12b_concurrency_llvm --test s04_native_heap_frames
cargo test --locked --offline -p slime-verify --test helium2_c05_parsers
cargo test --locked --offline -p slime-cli --test l03_review_adversarial --test l03_recursive_structures
cargo clippy --locked --offline -p slime-hir -p slime-mir -p slime-check -p slime-vm -p slime-cranelift -p slime-llvm -p slime-verify --all-targets -- -D warnings
cargo clippy --locked --offline -p slime-lower --lib --test helium3_z01_lang_v3 -- -D warnings
cargo check --locked --offline --workspace --exclude slime-cli
cargo check --locked --offline -p slime-cli --bin slime
python3 runtime/contracts/check_contracts.py
python3 tools/spec_facts.py --check
node tools/validate_editor.mjs
```

- `slime-lower::helium3_z01_lang_v3`: **5/5 PASS** (VM with `alloc_count == free_count`, Cranelift JIT `VerifyMode::Structural` + `verify_memory: true`, Native LLVM `-O0` ASan/UBSan or `compile_native` for Lock modules + `-O2`, Wasm32 Node; incl. `Shared<OnceLock<String>>` across `tasks { spawn }` asserting `calls == 1` and consistent winner `226`/`245`, `set()`-inside-`get_or_init()` trap, `E0330`/`E0331`/`E0510`/`E0301` negatives, `chunked_ready` 32/64-bit bounds).
- `slime-mir`: `v01_op_table` **7/7 PASS** (77 intrinsics / 247 ops), `g11_proof_realtime` + `g11_review_realtime_mir_adversarial` **PASS**.
- `slime-lower`: `h09_split_guard` **3/3**, `helium2_z01_closures` **2/2**, `helium2_z01_once` **4/4**, `test_rev_gamma_blind_z01_lang` **10/10**, `d03_review_runtime_adversarial` **14/14**, `test_rev_delta_blind_consolidate` **4/4**, `test_rev_beta_blind_fix_lsan` **4/4**, `t10_dyn_closures_shared_parity` **3/3** (incl. fused iterator `<= 2%`).
- `slime-cranelift`: `--lib` **23/23**, `c04_jit_containment` **4/4**, `s04_direct_lock` **2/2**, `s04_discard` **1/1**, `s04_lock_callback` **4/4**, `s04_nested` **4/4**, `t12b_concurrency_jit` **3/3**.
- `slime-llvm`: `h10_split_layout` **1/1**, `s04_native_heap_frames` **4/4**, `t12b_concurrency_llvm` **3/3**.
- `slime-verify`: `helium2_c05_parsers` **2/2**.
- `slime-cli`: `l03_recursive_structures` **31/31**, `l03_review_adversarial` **15/15**.
- `clippy --all-targets -- -D warnings`: **0w/0e** on 7 crates + `slime-lower --lib --test helium3_z01_lang_v3` **0w/0e**.
- `check_contracts.py`: `OK` (`721 exported functions`, `4151 / 8000 lines`).
- `spec_facts.py --check`: `OK` (`keywords=36`).
- `validate_editor.mjs`: `OK`.
- `git diff runtime/`: `0` lines.

## Open / Honest Notes

- **Pre-existing Clippy warning (untouched):** `crates/slime-lower/tests/test_rev_beta_blind_fix_lsan.rs:8` fails `clippy::doc_lazy_continuation` under `--all-targets -- -D warnings`.
- **Platform coverage:** verified on macOS `arm64` only. Linux LSan and Windows CI builds were not run locally.
- **Native LLVM `Lock` ASan:** `run_four_engines_i32` uses `slime_llvm::driver::compile_native` for `-O0`/`-O2` modules containing `slime_lock_create` (to link `slime_lock_*` / `slime_task_pool_*`), while non-`Lock` modules run `-O0 -fsanitize=address,undefined` directly via `clang`.
- **Nested `OnceLock<(String, Shared<i32>)>` in Cranelift JIT:** when `OnceReadLayer` is `Some`, `rt_once_lock_drop` skips `drop_fid` so `ONCE_HANDLE_BIT` buffers are freed solely by `OnceReadLayer`; a local `OnceLock` combining a `Table`/`String` with a `Shared<T>` would need separate `Shared`-slot release tracking. (`Shared<OnceLock<T>>` forbids nested `Shared<T>` at compile time via `E0330`.)
- **Native LLVM `OnceLock.get_or_init` worker-return unwind:** `containment.rs` `longjmp` unwind runs `@__slime_once_abort_cb` via `@__slime_task_push_cleanup`; non-`longjmp` `%worker_failed` return paths inside `tasks { spawn }` are not wrapped separately.
- **Binary size / perf vs `cdc18ee3`:** not rebuilt at `cdc18ee3` here; `t10_fused_iterator_matches_manual_loop_within_2_percent` and `native_100k_parked_tasks_stay_under_budget` passed.
