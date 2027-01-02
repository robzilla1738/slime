# Z01 `SLIME-26` closures, cycle breaking, and sound diagnostic precision (`helium-z01-slime26`)

Branch `v0.1.0/fix/helium-z01-slime26` starts from `origin/v0.1.0/fix/jan-progress`
(`8e17be57`).

## Machine and tool versions

- OS: macOS 27.3.0 arm64 (`Darwin 27.3.0 RELEASE_ARM64_T6050`)
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)`
- Clang/LLVM: `Homebrew clang version 23.1.8`
- Node: `v26.15.1`
- Python: `Python 3.15.3`

## Root-cause fixes

1. **`glob_cycles.rs` private helpers, `pub(crate)` exports, non-glob imports, and expanded `macro_rules!`.**
   - `crates/slime-migrate/src/glob_cycles.rs` previously required every item
     in a mutually recursive `use super::*` leaf to be `pub`, rejected private
     `use crate::...` imports, and rejected `Item::Macro` definitions left
     behind after local `macro_rules!` expansion.
   - `public_leaf` now tracks `exports` (via `emit_item_is_exported_vis`, so
     `pub(crate)` items remain exported while private helpers stay internal to
     the shared recursive module), `all_names` (public + private collision check),
     and private non-glob `crate`/`std`/`core`/`alloc` imports (requiring
     identical paths on shared local names and zero collisions with declared
     names). It also ignores non-`#[macro_export]` `macro_rules!` items.
   - `crates/slime-migrate/src/lib.rs` deduplicates identical top-level
     `use`/`pub use` lines when concatenating `shared_sources`.
   - Eliminates `borrow.checks <-> borrow.drops`, `ops.function <-> ops.module`,
     and `ops._function_recursive <-> ops.rvalues` `E0212` cycles in `slime-mir`
     (and downstream `slime-interop` / `slime-llvm`).
2. **Sibling cycle breaking (`crates/slime-migrate/src/lib.rs`).**
   - `plan_sibling_cycle_breaks` now records unbreakable cycles in
     `blocked_cycles` (passed to `find_shortest_mod_cycle`, cap raised `16 -> 64`)
     so one unbreakable cycle no longer halts breaking later cycles such as
     `bounds.analyze <-> bounds.stack_su`, `graph.plan <-> graph.plan_memory`,
     and `layout <-> layout_facts`.
   - `plan_sibling_cycle_breaks` Case 3 unions `submod_plans`'s
     `skip_lib_items` into `already_skip`, fixing double extraction of
     `trampoline/_crate_root` items (`with_u64_slice`, `with_u32_slice`,
     `with_bytes`, `with_bytes_mut`) in `slime-cranelift` so `prod_fns_total`
     remains exact (`14,704 -> 14,704`).
   - `plan_sibling_cycle_breaks` Case 2 adds `resolve_glob_reexport_owner` to
     forward pure `pub use <mod>::*;` chains when the declaring module shares
     the importer's parent (or is top-level), breaking
     `ir -> ops -> ops.check -> ir` in `slime-mir`.
   - `compute_super_glob_lines` now resolves Rust 2018 `{parent_dir}.rs` parent
     files, includes extracted `_crate_root.*` siblings, strips leading `self.`
     on `collect_use_leaves`, drops exact duplicate private `use` leaves, and
     (when the child's `use super::*` is private) filters unused items that are
     positively proven non-trait declarations in sibling files — breaking
     `passes.proved_opt.bounds_hoist <-> versioning` and
     `graph.plan <-> graph.validate`.
3. **Tuple `match` ref depth and `Lit::ByteStr` (`crates/slime-migrate/src/emit_expr.rs`).**
   - Added `bind_match_pat_safe_refs` so `match (a, b) { (x, y) => ... }` tracks
     per-element safe-ref provenance (`a: &i32, p: *const i32` clears `*x` while
     keeping `*q` flagged `M_DEREF`).
   - Fallback in `is_proven_safe_ref_scrutinee` now delegates to
     `self.safe_ref_depth_of_expr(expr) > 0`.
   - `Lit::ByteStr` infers `[u8]` with `safe_ref_depth = 1` (e.g. `*b"MZ"`,
     `for s in *b"ab"`).
4. **Scalar iterator `.cloned()` (`crates/slime-migrate/src/emit_expr.rs`).**
   - Added `is_safe_noop_cloned_receiver`: elides `.cloned()` only when
     `is_known_iterator_expr` holds and `infer_for_iter_info` yields a primitive
     `is_copy_scalar` element (after alias resolution). `Option<&T>.cloned()`,
     `Vec<String>.iter().cloned()`, and user-defined `#[derive(Copy, Clone)]`
     struct iterators stay flagged `M_CLONED_COPIED`.
5. **Parameter-position `impl Fn` / `&impl Fn` / `impl FnOnce` (`crates/slime-migrate/src/emit.rs`, `emit_item.rs`).**
   - Translates single-bound, unshadowed (including `use` / glob / `std` / `core`
     shadowing checks via `collect_shadowed_fn_traits`), modifier-free,
     lifetime-free `impl Fn(...)`, `&impl Fn(...)`, and `impl FnOnce(...)`
     parameters directly to `take f: Fn(...)` / `take f: FnOnce(...)`, while
     preserving any nested diagnostics on argument/return types (which surfaced
     1 nested `M_RAW_PTR` and 1 nested `M_DYN_TRAIT`).
   - Using `take` (rather than bare `f: Fn(...)`) is required by `slime-lower`:
     bare `f: Fn(...)` and `mut f: FnMut(...)` both fail `slime-lower` with
     `E0323: unsupported expression` even when accepted by `slime-check`.
     Consequently, `&mut impl FnMut(...)` and by-value `impl FnMut(...)` stay
     conservatively flagged `M_IMPL_TRAIT`.
6. **Pre-existing Clippy `missing_docs` fixes.**
   - Added doc comments in `crates/slime-migrate/tests/review_display_routes.rs`
     and `crates/slime-migrate/tests/review_constant_powers.rs`.
7. **Regression tests.**
   - Added `crates/slime-migrate/tests/helium_z01_slime26.rs` (5 tests covering
     private-helper/`pub(crate)` glob cycles with deduped `use` lines, skipping
     unbreakable cycles, scalar `.cloned()` elision and negative guards,
     `impl Fn`/`&impl Fn`/`impl FnOnce` + `FnMut`/shadowed negative guards, and
     tuple-match / byte-string `M_DEREF` provenance).

## Verification results

- **Strict Clippy (`-D warnings`, `--all-targets`):**
  `cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings`
  passed with **0 warnings, 0 errors**.
- **Rust tests (`cargo test --locked --offline -p slime-migrate --no-fail-fast`):**
  - First full parallel run (`slime26-final2` running concurrently): `61`
    binaries, `224` passed, `1` transient failure
    (`z01_review_spruce_w1j_adversarial::clean_package_json_reports_zero_diagnostics`
    reported `1` instead of `0` while running `fake_slime.sh` under heavy I/O).
  - Targeted rerun after the final `take f: Fn` / `FnMut` edit:
    - `helium_review_first_item`: **10 passed; 0 failed**
    - `helium_z01_closures`: **4 passed; 0 failed**
    - `helium_z01_slime26`: **5 passed; 0 failed**
    - `z01_review_spruce_w1j_adversarial`: **2 passed; 0 failed** (`6/6`
      consecutive runs total).
- **Python regression tests (`crates/slime-migrate/tests/*.py`):**
  All **9/9** scripts passed (`review_mixed_forward.py` exit 0 with
  `CARGO_TARGET_DIR` set, `test_block_imports.py` 5/5, `test_forwarding.py` 2/2,
  `test_module_packages.py` 2/2, `test_parent_bindings.py` 2/2,
  `test_prelude_export.py` 1/1, `test_review_block_scope.py` 1/1,
  `test_review_jan_paths.py` 1/1, `test_review_shadowed_import.py` 1/1).
- **Engine parity:**
  - Translated `probe.rs` (`release/slime-migrate file`, `7/7` clean,
    `diagnostics: []`, covering `impl Fn`, `&impl Fn`, `impl FnOnce`, tuple
    match deref, scalar `.iter().cloned()`, and `*b"ab"`):
    - `vm`: **`43`**
    - `jit`: **`43`**
    - `native`: **`43`**
  - `non_closure.slime` (tuple match deref, scalar `.iter().cloned()`, `*b"ab"`):
    - `vm`: **`42`**
    - `jit`: **`42`**
    - `native`: **`42`**
    - `wasm`: **`42`** (`2,028` bytes, Node `v26.15.1` calling exported `run()`).
  - Note: Wasm codegen on `probe.slime` (closures) hits a separate pre-existing
    `slime-llvm` wasm32 linker error (`wasm-ld: symbol exported via --export not found: __fat_call_0_0_0`).
- **Whole-package `slime check` progression:**
  - `slime-mir`: cleared `borrow.checks <-> borrow.drops`,
    `bounds.analyze <-> bounds.stack_su`, `graph.plan <-> graph.plan_memory`,
    `graph.plan <-> graph.validate`, `layout <-> layout_facts`,
    `ops.function <-> ops.module`, `ops._function_recursive <-> ops.rvalues`,
    `passes.proved_opt.bounds_hoist <-> versioning`, and
    `ir -> ops -> ops.check -> ir`. Remaining: **`1` error**
    (`E0212: ir -> ops -> ops.check -> passes.verify -> ir`).
  - `slime-interop`: `8 -> 7` errors (still blocked by `slime_mir` `E0212` +
    `E0203`).
  - `slime-llvm`: `16` errors (still blocked by `slime_mir` `E0212` + `E0203`).
  - `slime-hir` (batch, without `--check-rust`): `6` errors (`EMPTY`,
    `SOURCE_CACHE`, `INDEXED`, `ALL_MODULES`, `2× E0320` from unexpanded
    `include!`). Note: Phase 1 with `--check-rust` had `3` errors (`EMPTY`,
    `SOURCE_CACHE`, `INDEXED`).
- **`SLIME-26` batch scan (`release/slime-migrate batch`):**
  - Before (`slime26-base.json`, SHA-256 `80f7d03d8a09ca757d79a493de6880e1981c21894f0194b8044807aa44e02d3e`):
    `10,956 / 14,704` clean prod fns (`74.51%`), `trusted_only_dirty_prod = 90`,
    `slime_check_ok = 0/26`.
  - After (`slime26-final3.json`, SHA-256 `9b4a0ebbc86cd19fd3d923b1049845fe9bf34ce2dea7f4ebf049841e874ba481`):
    **`11,063 / 14,704` clean prod fns (`75.24%`, `+107` / `+0.73 pp`)**,
    `trusted_only_dirty_prod = 97` (`+7`), `slime_check_ok = 0/26`.

| Diagnostic | Dirty prod before | Dirty prod after | Delta | Total before | Total after | Delta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `M_DEREF` | `1,142` | `1,098` | `-44` | `3,728` | `3,327` | `-401` |
| `M_IMPL_TRAIT` | `387` | `255` | `-132` | `498` | `307` | `-191` |
| `M_LOSSY_CAST` | `867` | `866` | `-1` | `3,217` | `3,215` | `-2` |
| `M_CLONED_COPIED` | `799` | `799` | `0` | `1,405` | `1,404` | `-1` |
| `M_RAW_PTR` | `228` | `229` | `+1` | `613` | `614` | `+1` |
| `M_DYN_TRAIT` | `141` | `142` | `+1` | `227` | `228` | `+1` |

## Binary size cost

| Artifact | Phase 1 (`702d69c4`) | After (`helium-z01-slime26`) | Delta | SHA-256 |
| --- | ---: | ---: | ---: | --- |
| `release/slime-migrate` | `3,904,640` B | `3,923,904` B | `+19,264` B (`+0.49%`) | `bf049c23c4cd87069917593f48f6f0548db0fe73a66e23fd8b8ccba80799aa62` |
| `debug/slime-migrate` | `12,601,280` B | `12,728,320` B | `+127,040` B (`+1.01%`) | `12a5dcfbe1f249dcc17adc36f8ba53fa1d65a48f31cfbb9a30e54265939671ff` |
| `debug/slime` | n/a (base `8e17be57` untouched) | `181,008,448` B | `0` B (`0.00%`) | `9329eaf5e70fc991573928fd987c6b3a4bb6ecb2235a370c6227c3399d14ffab` |

## Still open (honest gaps, no nerfs)

- **`OnceLock<T>` / module-level mutable `static` storage (`56` line hits across `SLIME-26`):**
  `crates/slime-syntax` and `crates/slime-hir` have `0` hits for `Kw::Static`,
  `TokenKind::Static`, or `HirStatic`. Slime lacks process-global mutable
  `static` / `OnceLock<T>` storage across check/lower/VM/Cranelift/LLVM/Wasm
  (those crates are also actively edited by parallel wave peers). Silently
  dropping `OnceLock` caching or turning it into `const` would violate
  semantics, so `slime-hir`, `slime-syntax`, and `slime-stdlib` remain blocked
  on real once-init static storage in Slime.
- **`slime-mir` final cross-directory cycle (`ir -> ops -> ops.check -> passes.verify -> ir`):**
  `ops/mod.rs` declares `pub mod check;` and `pub use check::*;` while `ir.rs`
  does `pub use crate::ops::*;` and `ops/check.rs` calls `passes::verify`
  which imports `crate::ir::*`. Breaking that requires rewriting all
  cross-directory `crate.ir.*` references around `ops/mod.slime` (or changing
  Slime's module-level cycle detector).
- **`SLIME-26` `>= 90%` clean prod target & `slime_check_ok`:**
  Currently `75.24%` (`11,063 / 14,704`, `1,991` fns short of `90%`) and `0/26`
  `slime_check_ok`. Top remaining dirty-prod drivers: `M_DEREF` (`1,098`,
  largely cross-crate enum/field types), `M_LOSSY_CAST` (`866`),
  `M_CLONED_COPIED` (`799`, mostly non-scalar/cross-crate structs and
  `Option<&T>`), `M_FORMAT_SPEC` (`467`, mostly `:?` debug formatting),
  `M_IMPL_TRAIT` (`255`, mostly `FnMut` and glob-shadowed `Into<String>`),
  `M_TO_OWNED` (`248`), `M_RAW_PTR` (`229`, genuinely `unsafe`).
- **`slime-lower` closure parameter limits:**
  Pre-bound capturing closure variables passed to `take f: Fn(...)` hit
  `E0323: a callback with a captured environment cannot become a function pointer`;
  `mut f: FnMut(...)` hits `E0323: unsupported expression`; wasm32 closures hit
  `wasm-ld: symbol exported via --export not found: __fat_call_0_0_0`.
- **Host / corpus coverage:** macOS arm64 only; Linux/Windows reruns,
  quiet-host timing checks, full `tools/ci.sh`, and `OPEN-100` remain open.

## Exact commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.slime-local/targets/helium-z01-slime26"
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"

cargo build --locked --offline --release -p slime-migrate
cargo build --locked --offline -p slime-cli
cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings
cargo test --locked --offline -p slime-migrate --no-fail-fast
cargo test --locked --offline -p slime-migrate \
  --test z01_review_spruce_w1j_adversarial \
  --test helium_z01_slime26 \
  --test helium_review_first_item \
  --test helium_z01_closures

SLIME_BIN="$SLIME_BIN" python3 -B crates/slime-migrate/tests/review_mixed_forward.py
for t in crates/slime-migrate/tests/test_*.py; do
  SLIME_BIN="$SLIME_BIN" SLIME_MIGRATE_BIN="$CARGO_TARGET_DIR/release/slime-migrate" python3 -B "$t"
done

"$CARGO_TARGET_DIR/release/slime-migrate" file "$CARGO_TARGET_DIR/parity26/probe.rs" \
  -o "$CARGO_TARGET_DIR/parity26/probe_final.slime" --json > "$CARGO_TARGET_DIR/parity26/probe_final.json"
"$SLIME_BIN" run --no-record --backend vm "$CARGO_TARGET_DIR/parity26/probe_final.slime"
"$SLIME_BIN" run --no-record --backend jit "$CARGO_TARGET_DIR/parity26/probe_final.slime"
"$SLIME_BIN" run --no-record --backend native "$CARGO_TARGET_DIR/parity26/probe_final.slime"
"$SLIME_BIN" build "$CARGO_TARGET_DIR/parity26/non_closure.slime" --target wasm \
  --out "$CARGO_TARGET_DIR/parity26/wasm_nc"

"$CARGO_TARGET_DIR/release/slime-migrate" crate crates/slime-mir \
  -o "$CARGO_TARGET_DIR/chk-mir6" --json > "$CARGO_TARGET_DIR/chk-mir6.json"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/chk-mir6" --offline

"$CARGO_TARGET_DIR/release/slime-migrate" batch "$CARGO_TARGET_DIR/slime26.txt" \
  -o "$CARGO_TARGET_DIR/slime26-final3" --json > "$CARGO_TARGET_DIR/slime26-final3.json"
```
