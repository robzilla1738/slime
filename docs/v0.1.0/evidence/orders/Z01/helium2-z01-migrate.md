# Z01 `helium2-z01-migrate` Evidence

- **Order / Track:** Z01 (`slime-migrate` coverage, cross-dir cycle breaking, sound Rust→Slime lowering)
- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Branch:** `v0.1.0/fix/helium2-z01-migrate`
- **Commits:**
  - `da0fdeb0` — `slime-migrate: cross-dir facade cycles, type-indexed lowering, and debug/radix formatting` (`crates/slime-migrate/src/` + `crates/slime-migrate/tests/helium2_z01_migrate.rs`)
  - `df79d47c` — `slime-migrate: update two outdated negative assertions backed by rustc proof` (`crates/slime-migrate/tests/z01_round2_regressions.rs`, `crates/slime-migrate/tests/z01_closure2_rev_adversarial.rs`)
  - Evidence commit adds this file.
- **Machine:** `Darwin 27.3.0 arm64`
- **Tools:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang 23.1.8`, `llvm 23.1.8`, `Python 3.15.3`
- **Slime reference binary:** shared release build from `64783de0` (`SLIME_BIN`)
- **Release binary size (`target/release/slime-migrate`):** `4,189,648` bytes (base `64783de0` release binary was not separately rebuilt on this machine, so no base byte delta is claimed)
- **Artifact hashes (JSON outputs kept out of Git):**
  - `base.json` (`64783de0` baseline, `SLIME-26`): `0b3148df3fb777ac88f296b6ad0fb76be11083690111b390ef2bcfb2b6a8ee6b`
  - `final2.json` (`da0fdeb0` final binary, `SLIME-26`): `4acfe5f6ba0b0c911cda81691bd076a9b068b7ff70ae60360142a9c84e705ffb`
  - `c20_final2.json` (`da0fdeb0` final binary, 20 cached crates): `57485c5a25e4380333565164a95839d1de3fce6f68014c8d54e4607982c788bb`

## Summary of Changes

1. **General cross-directory facade cycle breaking & module visibility (`src/lib.rs`, `src/emit.rs`, `src/emit_item.rs`, `src/emit_item/into_text.rs`, `src/parent_imports.rs`, `src/block_imports.rs`):**
   - Extended `plan_facade_cycle_breaks` to 128 rounds modeling `glob_cycles` synthetic `shared` nodes, stripping leading `self.` in `resolve_use_target_mod`, promoting private modules only when safe, and extracting re-exported inline modules (`extract_reexported_inline_mods`).
   - Added `collect_mod_exported_names` (tracking private items for `super::` descendant dispatch via `ModExportTable`), `collect_private_mod_dots` + `collect_inline_child_super_uses` (`promote_for_child`), `promote_descendant_mod_imports`, and `propagate_empty_parent_globs` (including `super.*`).
   - Extended `collect_local_dep_indices` to run `MacroTable` expansion on local dependencies and record dep `mod_exported_names` / `mod_export_is_non_trait`.
   - Made generated helper traits `RustIntoText` and `RustAsText` private (`trait`, not `pub trait`) in `src/emit_item/into_text.rs` to eliminate cross-module `E0211: ambiguous import RustIntoText`, and deduplicated shared top-level `use`/`pub use` and helper blocks (`RustIntoText`, `RustAsText`, `__migrate_utf8*`, `__migrate_trunc*`) in `dedup_shared_slime`.
   - Extended `block_imports.rs` to resolve aliases, globs, and non-function items (`Struct`, `Enum`, `Type`, `Trait`, `Const`, `Static`, `Fn`), rewrite multi-segment leading-alias paths, and visit type paths.
   - Extended `parent_imports.rs` (`InlineScope::new_in_mod`) to forward private `super.` imports alongside `crate.` imports.
   - Result on `slime-mir` (`174` files, `83,973` LOC): **`0` `E0212` cycles, `0` `E0210` duplicates, `0` `E0203`, `0` `E0202`** (`39` remaining `slime check` errors: `9 E0211`, `10 E0324`, `20 E0321`).

2. **Sound type-indexed Rust→Slime lowering (`src/index.rs`, `src/emit_expr.rs`, `src/emit_expr/debug_fmt.rs`, `src/macros.rs`):**
   - Restricted `CrateIndex` population to `src/` so integration tests cannot poison production type lookups; added `overlay_local_file` so private same-name structs/functions resolve within their declaring file; merged `view_types`, `custom_debug_types`, `custom_clone_types`, `derive_clone_types`, `debug_types`, `trait_method_names`, `mod_exported_names`, `mod_export_is_non_trait`, and `unit_enum_discs`.
   - **`M_DEREF`:** nested `let`/`let-else` safe-ref provenance into `TupleStruct`/`Struct`, `Pat::Type` closure params, `find|filter|take_while|skip_while|partition|inspect` closure hints, and `unwrap_or` depth propagation (`recv_depth.min(arg_depth)`). Raw pointers, `unsafe`, and `Box` derefs remain flagged.
   - **`M_LOSSY_CAST`:** unit-enum `Enum::Variant as TargetInt` folding via `eval_int_discriminant`, exact constant int→`f32`/`f64` range checks (`|v| <= 2^24` for `f32`, `|v| <= 2^53` for `f64`), `("u16", "isize")` widening, negative literal fitting, and compound expression type inference (`Expr::Array`, `Expr::Repeat`, `vec![]`, `Expr::Struct`, diverging `If`/`Match` arms, `and_then`, `map`, `len_utf8`/`len_utf16`, `subsec_*`, `position`/`rposition`, `as_slice`). Float→int, `u64→f64`, and overflowing literals (e.g. `16_777_217 as f32`) remain flagged.
   - **`M_CLONED_COPIED`:** recursive `Option<T>`, `Result<T, E>`, and tuple checks in `is_safe_copy_type_rec`; iterator-only `.copied()` for `str` and `.cloned()` for unambiguous non-generic non-view `#[derive(Clone)]` types without manual `impl Clone` (bare `String`/`str` at root and `Option<&T>.copied()`/`cloned()` remain flagged).
   - **`M_FORMAT_SPEC`:** new `src/emit_expr/debug_fmt.rs` lowering `{:?}` for `bool`, integers, `str`, `String`, `char`, `Option<T>`, `Result<T, E>`, tuples (<=8), `Vec<T>`/`[T]` of scalars/`str`/`String`/`char`, and unambiguous `#[derive(Debug)]` unit/tuple/named structs & enums (<=64 variants, no lifetimes/generics/raw ptr/`Box`, no manual `impl Debug`); Rust-exact `\u{hex}` control escapes and `.to_string()` on unit arms; unsigned `{:#x}`/`{:#X}`/`{:#b}`/`{:#0Nx}`/`{:#0NX}`/`{:#0Nb}` via `lower_alt_radix_spec`. Custom `Debug`, lifetime/view structs, signed `{:#x}`, UTF-8 fill chars, invalid widths, and unsupported specifiers (e.g. `{:e}`, `{:z}`) remain flagged.
   - **`M_IMPL_TRAIT`:** `impl AsRef<str>` via private `RustAsText` (preserving `.as_ref()` when receiver type starts with `RustAsTextArg`), module-aware `glob_import_may_shadow`, and safe std trait `as _` imports (`std.fmt.Write`, `std.io.{Read, Write, BufRead, Seek}`).
   - **`M_TO_OWNED` / `M_MUT_ITER`:** `String::from_utf8_lossy`, `str::to_owned`, `VecDeque`/`BinaryHeap` collection imports, and `Set<T>` `union`/`intersection`/`difference`/`symmetric_difference` iteration.

## SLIME-26 Before / After (`64783de0` → `da0fdeb0`)

| Metric | Base (`64783de0`) | Final (`da0fdeb0`) | Delta |
| --- | ---: | ---: | ---: |
| Clean prod functions | `11,086 / 14,738` | `11,602 / 14,738` | `+516` |
| Clean prod % | `75.22%` | `78.72%` | `+3.50 pp` |
| `trusted_only_dirty_prod` | `97` | `137` | `+40` |
| `slime_check_ok` (on `64783de0` Slime) | `0 / 26` | `0 / 26` | `0` |

### Dirty Prod Functions by Diagnostic (`dirty_prod_by_diag`)

| Diagnostic | Base | Final | Delta |
| --- | ---: | ---: | ---: |
| `M_DEREF` | 1,103 | 887 | -216 |
| `M_LOSSY_CAST` | 869 | 685 | -184 |
| `M_CLONED_COPIED` | 803 | 639 | -164 |
| `M_FORMAT_SPEC` | 468 | 326 | -142 |
| `M_IMPL_TRAIT` | 255 | 234 | -21 |
| `M_TO_OWNED` | 248 | 198 | -50 |
| `M_RAW_PTR` | 229 | 229 | 0 |
| `M_MUT_ITER` | 194 | 184 | -10 |
| `M_BLOCK_IMPORT` | 171 | 101 | -70 |
| `M_DYN_TRAIT` | 142 | 142 | 0 |
| `M_SHARED_PTR` | 108 | 108 | 0 |
| `M_UNSAFE` | 56 | 56 | 0 |
| `M_UNSUPPORTED_PAT` | 53 | 53 | 0 |
| `M_CFG_ATTR` | 46 | 46 | 0 |
| `M_AMBIGUOUS_NOT` | 41 | 38 | -3 |
| `M_MACRO_UNEXPANDED` | 40 | 40 | 0 |
| `M_CFG_MACRO` | 39 | 39 | 0 |
| `M_UNINIT_LET` | 34 | 34 | 0 |

### Per-Crate `SLIME-26` Breakdown

| Crate | Clean Prod | % | Trusted-only | Files | Rust LOC | `slime check` Errors |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `slime-app` | 106 / 119 | 89.08% | 0 | 7 | 3,578 | 7 |
| `slime-check` | 588 / 816 | 72.06% | 0 | 146 | 64,159 | 552 |
| `slime-cli` | 1,200 / 1,625 | 73.85% | 0 | 404 | 163,329 | 1,078 |
| `slime-cranelift` | 418 / 831 | 50.30% | 119 | 110 | 51,045 | 84 |
| `slime-db` | 353 / 501 | 70.46% | 0 | 55 | 33,034 | 732 |
| `slime-debug` | 248 / 299 | 82.94% | 0 | 23 | 17,140 | 186 |
| `slime-diagnostics` | 182 / 200 | 91.00% | 0 | 10 | 6,135 | 284 |
| `slime-fuzz` | 130 / 153 | 84.97% | 0 | 18 | 9,765 | 6 |
| `slime-gpu` | 552 / 652 | 84.66% | 0 | 74 | 49,925 | 77 |
| `slime-hir` | 182 / 232 | 78.45% | 0 | 52 | 15,034 | 6 (`4 E0321`, `2 E0320`) |
| `slime-interop` | 645 / 755 | 85.43% | 0 | 89 | 66,420 | 3 |
| `slime-io` | 361 / 420 | 85.95% | 0 | 20 | 9,282 | 11 |
| `slime-llvm` | 702 / 841 | 83.47% | 0 | 192 | 93,466 | 21 |
| `slime-lower` | 826 / 1,044 | 79.12% | 0 | 327 | 128,529 | 621 |
| `slime-lsp` | 75 / 100 | 75.00% | 0 | 14 | 5,881 | 1,299 |
| `slime-math` | 187 / 222 | 84.23% | 0 | 17 | 7,491 | 39 |
| `slime-mir` | 1,063 / 1,315 | 80.84% | 0 | 174 | 83,973 | 39 (`9 E0211`, `10 E0324`, `20 E0321`) |
| `slime-net` | 475 / 553 | 85.90% | 0 | 46 | 26,105 | 28 |
| `slime-pkg` | 344 / 422 | 81.52% | 0 | 66 | 32,807 | 625 |
| `slime-replay` | 1,291 / 1,512 | 85.38% | 0 | 106 | 79,871 | 161 |
| `slime-stdlib` | 5 / 7 | 71.43% | 0 | 13 | 2,554 | 5 (`3 E0321`, `2 E0320`) |
| `slime-store` | 426 / 549 | 77.60% | 0 | 25 | 18,221 | 40 |
| `slime-syntax` | 409 / 428 | 95.56% | 0 | 72 | 17,744 | 1 (`1 E0321: EMPTY`) |
| `slime-tasks` | 266 / 347 | 76.66% | 1 | 39 | 17,258 | 35 |
| `slime-vm` | 480 / 673 | 71.32% | 0 | 126 | 48,111 | 78 |
| `slime-wasm` | 88 / 122 | 72.13% | 17 | 8 | 4,485 | 674 |

## 20 Cached Permissively-Licensed Cargo Crates (Offline)

Measured offline from the local Cargo registry cache (`index.crates.io-1949cf8c6b5b557f`, zero network fetches): **`934 / 1,299` (`71.90%`)**, `trusted_only=136`, `slime_check_ok=0/20`.

| Crate | Version | License | Clean Prod | % | `slime check` Errors |
| --- | --- | --- | ---: | ---: | ---: |
| `adler2` | 2.0.1 | `0BSD OR MIT OR Apache-2.0` | 12 / 14 | 85.71% | 3 |
| `base64` | 0.22.1 | `MIT OR Apache-2.0` | 169 / 189 | 89.42% | 1 |
| `byteorder` | 1.5.0 | `Unlicense OR MIT` | 95 / 157 | 60.51% | 21 |
| `crc32fast` | 1.5.0 | `MIT OR Apache-2.0` | 29 / 39 | 74.36% | 1 |
| `data-encoding` | 2.12.0 | `MIT` | 55 / 76 | 72.37% | 2 |
| `either` | 1.19.0 | `MIT OR Apache-2.0` | 157 / 174 | 90.23% | 14 |
| `equivalent` | 1.0.3 | `Apache-2.0 OR MIT` | 2 / 2 | 100.00% | 4 |
| `fixedbitset` | 0.5.9 | `MIT OR Apache-2.0` | 102 / 189 | 53.97% | 13 |
| `foldhash` | 0.2.0 | `Zlib` | 52 / 62 | 83.87% | 2 |
| `glob` | 0.3.4 | `MIT OR Apache-2.0` | 28 / 36 | 77.78% | 11 |
| `hex` | 0.4.3 | `MIT OR Apache-2.0` | 15 / 24 | 62.50% | 6 |
| `hmac` | 0.13.0 | `MIT OR Apache-2.0` | 26 / 30 | 86.67% | 51 |
| `itoa` | 1.0.19 | `MIT OR Apache-2.0` | 5 / 24 | 20.83% | 2 |
| `leb128` | 0.2.7 | `MIT OR Apache-2.0` | 8 / 13 | 61.54% | 3 |
| `lru-slab` | 0.1.3 | `MIT OR Apache-2.0 OR Zlib` | 28 / 34 | 82.35% | 13 |
| `md-5` | 0.11.0 | `MIT OR Apache-2.0` | 13 / 17 | 76.47% | 21 |
| `percent-encoding` | 2.3.2 | `MIT OR Apache-2.0` | 18 / 26 | 69.23% | 19 |
| `semver` | 1.0.28 | `MIT OR Apache-2.0` | 70 / 92 | 76.09% | 10 |
| `sha2` | 0.10.9 | `MIT OR Apache-2.0` | 29 / 72 | 40.28% | 31 |
| `strsim` | 0.11.1 | `MIT` | 21 / 29 | 72.41% | 3 |

## Live Runtime Parity (`rustc` vs Slime VM / JIT / Native)

Translated `parity.rs` (`3/3` clean prod fns, `diagnostics: []`, `slime check`: `0 errors, 0 warnings`) exercising `{:?}` (`bool`, `u32`, `str` with `\" \\ \n \t \r \0 \u{1} \u{1b} \u{7f}`, `char`, `Option`, `Result`, tuples, `Vec<u32>`, `Vec<&str>`, `Vec<char>`, unit/tuple/named structs, unit/tuple/struct enums), `{:#x}`/`{:#X}`/`{:#04x}`/`{:#06x}`/`{:#b}`/`{:08x}`, `impl Into<String>`, `impl AsRef<str>`, unit-enum `as u32` & `as u32 as f32`, `Map.get().cloned()` on `#[derive(Clone)]`, and `*map.get().unwrap_or(&zero)`.

```sh
rustc --edition 2021 parity.rs -o parity_rs && ./parity_rs > rs.out
"$SLIME_BIN" run parity.slime > vm.out
"$SLIME_BIN" run --backend jit parity.slime > jit.out
"$SLIME_BIN" build parity.slime -o parity_native && ./parity_native/parity > native.out
diff -u rs.out vm.out && diff -u rs.out jit.out && diff -u rs.out native.out
```

Result: **`VM PARITY EXACT`**, **`JIT PARITY EXACT`**, **`NATIVE PARITY EXACT`** (`parity_native/parity`: `87,112` bytes, `42,280` bytes code).

## Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-migrate
# Full Rust suite (with temp symlink $CARGO_TARGET_DIR/debug/slime -> $SLIME_BIN, removed after)
SLIME_BIN="$SLIME_BIN" cargo test --locked --offline -p slime-migrate --no-fail-fast
# After Commit 2 updating the two outdated assertions:
SLIME_BIN="$SLIME_BIN" cargo test --locked --offline -p slime-migrate --test helium2_z01_migrate --test z01_round2_regressions --test z01_closure2_rev_adversarial
cargo clippy --locked --offline -p slime-migrate --test z01_round2_regressions --test z01_closure2_rev_adversarial -- -D warnings
# Python suite (all 9 scripts, with CARGO_TARGET_DIR and SLIME_BIN set):
for py in crates/slime-migrate/tests/*.py; do CARGO_TARGET_DIR="$TGT" SLIME_BIN="$SLIME_BIN" SLIME_MIGRATE_BIN="$TGT/release/slime-migrate" python3 "$py"; done
```

- **Strict Clippy (`--all-targets -- -D warnings`):** **0 warnings, 0 errors.**
- **Full `cargo test -p slime-migrate --no-fail-fast`:** all ~50 test binaries passed except:
  - `helium2_z01_migrate::debug_fmt_control_escapes_unit_arms_and_compound_inference` (test fixture had `&'static str` lifetime struct `Pair`, fixed and split into positive owned `Pair(i32, bool)` + negative `ViewPair<'a>` before Commit 1; re-run: **`9/9 PASS`**).
  - `z01_round2_regressions::silent_semantic_changes_are_fixed_or_flagged` (updated in Commit 2 `df79d47c` because `{:?}` on `u32` now lowers identically to `rustc`; replaced negative assert with unsupported `{:e}` while asserting `{:?}` emits no `M_FORMAT_SPEC`; `rustc` proof: `debug=42 lower_exp=4.2e1`; re-run: **`7/7 PASS`**).
  - `z01_closure2_rev_adversarial::rev_cast_and_fmt_spec_honesty_bounds` (updated in Commit 2 `df79d47c` because `42i32 as f32 == 42.0f32` (`0x42280000`) is exact in IEEE 754 binary32 and `42.to_f32()` passes `slime test`; kept `lossy_lit_to_f32` asserting `M_LOSSY_CAST` on `16_777_217 as f32` (`16777216.0f32 != 16777217.0`); re-run: **`6/6 PASS`**).
- **Python regression scripts:** **9/9 PASS** (`review_mixed_forward.py` requires `CARGO_TARGET_DIR` and `SLIME_BIN`; verified OK with both set; all other 8 scripts passed in the same run).
- **Pre-existing test harness note:** 5 tests in `z01_review_adversarial` and `z01_review_round2` expect `$CARGO_TARGET_DIR/debug/slime` beside `slime-migrate` instead of `SLIME_BIN`; those files were not modified and passed via a temporary symlink deleted immediately afterward.

## What Is Still Not True (Honest Open Gaps)

1. **`>= 90%` clean production target (`13,265 / 14,738`) not yet reached:** current result is **`78.72%` (`11,602 / 14,738`)**. Reaching 90% without nerfing requires further sound lowering on `M_DEREF` (`887`), `M_LOSSY_CAST` (`685`), `M_CLONED_COPIED` (`639`), `M_FORMAT_SPEC` (`326`), `M_IMPL_TRAIT` (`234`, ~`120+` `impl FnMut` pending `z01-lang`), `M_TO_OWNED` (`198`), `M_MUT_ITER` (`184`), and `M_BLOCK_IMPORT` (`101`), while genuinely unsafe/non-equivalent Rust constructs (`M_RAW_PTR:229`, `M_DYN_TRAIT:142`, `M_SHARED_PTR:108`, `M_UNSAFE:56`, `M_UNSUPPORTED_PAT:53`, `M_CFG_ATTR:46`, `M_MACRO_UNEXPANDED:40`, `M_CFG_MACRO:39`, `M_UNINIT_LET:34`) must stay flagged.
2. **`slime_check_ok` is still `0/26` on `64783de0` Slime (and `0/20` on cached crates):**
   - `slime-syntax` has **1** error (`E0321: EMPTY`, `OnceLock<Token>`), `slime-stdlib` has **5** (`EMPTY` + `SOURCE_CACHE` + `STD_MODULE_COUNT`), `slime-hir` has **6** (same family), and `slime-mir` has **39** (`9 E0211` missing `std.error.Error`/`Display`/`PartialEq`/`Hash`, `10 E0324` unsupported block items, `20 E0321` const tables/edges).
   - `helium2-z01-lang` (`d7fdc865f7323893456cc833b82b6afd2434eb02`) landed on staging (`0b3658dd`) during finalization while this branch stayed strictly on base `64783de0`. A Phase 2 wiring pass on top of staging (`@once` lowering for `OnceLock`/`LazyLock` and `FnMut` closure params) is the direct next step to flip `slime-syntax`, `slime-stdlib`, and `slime-hir` to `slime_check_ok`.
3. **Cross-OS proof:** verified on macOS arm64 only; Linux/Windows CI runs remain open after merge.
4. **Release binary size delta:** `4,189,648` bytes measured for `da0fdeb0` (Round 1); `4,259,568` bytes measured for Round 2 (`+69,920` bytes for the exact 914-range `rustc 1.100.1` Unicode `char::escape_debug` table in `debug_fmt_unicode.rs`). Base `64783de0` release binary size was not separately built during this session, so the 1% size guard comparison against base remains open if required.

## Round 2 Fixes (`#461` / `#463`, on top of verbatim `15c8fd10`)

Fast-forward merged `origin/v0.1.0/review/helium2-z01-migrate` (`15c8fd1047ca1296922172d856f327c2`, `crates/slime-migrate/tests/test_rev_beta_blind_z01_migrate.rs`, untouched) and fixed all 4 soundness blockers plus both review notes:

1. **Single-evaluation `Debug` (`src/emit_expr/debug_fmt.rs`):** bound `({value})` once via `(match ({value}) { __dbg_t{N} => ... })` with a monotonic counter across tuples, tuple structs, named structs, `Option`, `Result`, and enums (and `(match ({value}) { _ => "{ty_name}" })` for unit/empty structs so side effects are never dropped).
2. **Exact Unicode `Debug` escaping (`src/emit_expr/debug_fmt_unicode.rs`, `src/emit_expr/debug_fmt.rs`):** generated the exact 914 non-printable scalar ranges `>= 0x80` from `rustc 1.100.1` `char::escape_debug` (all ASCII `0..0x80` verified exact) and emitted `{prefix}__dbg_non_printable(code)` whenever `str`/`String`/`char` `{:?}` is used (also deduplicated via `fn __dbg_` in `dedup_shared_slime`).
3. **Closure parameter shadowing (`src/emit_expr.rs`):** `infer_option_fn_ret` now honors explicit closure return types, resolves single-param identity closures in `map` (never `and_then`) against the receiver's inner payload type, and returns `None` if `cl.body` mentions any shadowed closure parameter (reusing `Self::collect_pat_bound_names`).
4. **Removed unrelated free-fn fallback (`src/emit_expr.rs`):** deleted `.or_else(|| self.index.fn_ret(&second))` on 2-segment calls so unknown `other_crate::tag()` never borrows unrelated free `fn tag()`.
5. **Defensive `.unsigned_abs()` (`src/emit_expr.rs`)** on both `max_exact: u128` cast-folding checks.
6. **`is_pure_facade` guard (`src/lib.rs`):** `promote_descendant_mod_imports` now checks the same pure-facade predicate as `check_module_promotable_for_importer` before widening a private module to `pub mod`.

### Round 2 Verification Results

- **`SLIME-26` (`final_r2.json` sha256 `d300142df8f1457f33bac8ba5ce4456a54a76b2f4bcf1a871f29a01263b84e74`):** **`11,595 / 14,738 (78.67%)`** (`+509` vs `64783de0` `11,086`; `-7` vs Round 1 from honestly dropping the unsound free-fn fallback), `trusted_only=137`, `M_DEREF: 890`, `M_LOSSY_CAST: 688`, `M_CLONED_COPIED: 639`, `M_FORMAT_SPEC: 327`, `M_IMPL_TRAIT: 234`, `M_RAW_PTR: 229`, `M_TO_OWNED: 203`, `M_MUT_ITER: 184`, `M_BLOCK_IMPORT: 101`.
- **Key crates unchanged:** `slime-syntax` `409/428 (95.56%, 1 E0321)`, `slime-stdlib` `5/7 (71.43%, 3 E0321, 2 E0320)`, `slime-hir` `182/232 (78.45%, 4 E0321, 2 E0320)`, `slime-mir` `1063/1315 (80.84%, 39 errs: 9 E0211, 10 E0324, 20 E0321; 0 E0212/E0210/E0203/E0202)`.
- **Strict Clippy (`-p slime-migrate --all-targets -- -D warnings`):** **0 warnings, 0 errors.**
- **Blind review tests (`test_rev_beta_blind_z01_migrate`, verbatim):** **`7 passed; 0 failed`** (`0.21s`).
- **Full Rust suite (`cargo test --locked --offline -p slime-migrate --no-fail-fast`, temp `$CARGO_TARGET_DIR/debug/slime` symlink removed after):** **`ALL_TEST_RC=0`** (incl. `helium2_z01_migrate` **9/9**, `z01_closure2_rev_adversarial` **6/6**, `z01_round2_regressions` **7/7**).
- **Python suite (`crates/slime-migrate/tests/*.py`, `CARGO_TARGET_DIR` + `SLIME_BIN` set):** **`PY_FAIL=0` (9/9 PASS)**.
- **Round 2 live parity (`rustc` vs VM / JIT / Native, 14 lines incl. single-eval tuple/struct `Debug`, `\u{85}`/`\u{a0}`/`\u{200b}`/`\u{2028}`/`\u{feff}`/`é`/`中`/`\x07`, and closure-shadowed `Option::map`):** **`R2 PARITY EXACT`** (`p_native/p`: `102,896` bytes).
