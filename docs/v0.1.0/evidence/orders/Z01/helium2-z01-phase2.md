# Z01 Phase 2 (`helium2-z01-phase2`) Evidence

- **Order / Track:** Z01 Phase 2 (`slime-migrate` wiring for `@once const` and capturing `FnMut`, `const` cast folding, enum glob/variant expansion, `to_owned` inference, and extracted-helper broadcast cycle breaking)
- **Base commit:** `f69e87a58ee7e8936bdd0050b067772c4464fb3b` (`origin/v0.1.0/fix/helium-v2-staging`, 15 tracks staged incl. `z01-lang` and Phase 1 `5ee8b121`)
- **Branch:** `v0.1.0/fix/helium2-z01-phase2`
- **Commits:**
  - `5d58e71509d167bed4be6bc2412661a833915e19` — `slime-migrate: wire @once const, capturing FnMut, const casts, enum globs, and extracted-helper broadcast`
  - `bc7d0d7681946513ec640c042692358a06697ffc` — `slime-migrate: update two outdated pre-FnMut assertions backed by live slime proof`
  - `14eca0e456a2e680987b33e25a424b2e1f25a883` — Round 1 evidence
  - `6648d83fe2ed8882ef0a7e4209f50014d89cc824` — verbatim `@rev-beta` blind test (`crates/slime-migrate/tests/test_rev_beta_blind_z01_phase2.rs`, unmodified)
  - `6957e3aea3de1718ba067cc300a2bd5e9fc5fbac` — `slime-migrate: fix Round 2 blind blockers (by-val FnMut, shadowed FnMut, @once const fail-closed, enum import precedence)`
  - Evidence commit updates this file with Round 2 numbers and verification.
- **Machine:** `Darwin 27.3.0 arm64` (macOS arm64 only; Linux/Windows not run in this track)
- **Tools:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `llvm-config 23.1.8`, `Python 3.15.3`
- **Slime reference binary:** release build of `f69e87a58ee7e8936bdd0050b067772c4464fb3b` (`39,957,312` B, `SLIME_BIN`)
- **Release binary size (`target/release/slime-migrate`):** `4,516,400` bytes (Round 1 `5d58e715` was `4,496,592` B; Phase 1 `da0fdeb0` in `helium2-z01-migrate.md` reported `4,189,648` B)
- **Artifact hashes (JSON outputs kept out of Git):**
  - Round 2 `r2_s26.json` (`6957e3ae`, `SLIME-26`): `9e55c0aaa4dbf2197f0cb99097d64641b9ca210d03fa4f67486070511aa366c4`
  - Round 2 `r2_c20.json` (`6957e3ae`, `CRATES-20`): `b5197840b737588c7178e4e48aa4f741e3066c3a024d409e8e0e17436ba4ec22`
  - Round 1 `p2_s26_final.json` (`5d58e715`, `SLIME-26`): `cb6ca9a21ead3836e07e766ee53fb23d16125066cac78b5a4d0390b1e66a92f8`
  - Round 1 `p2_c20_final.json` (`5d58e715`, `CRATES-20`): `d36eb3c7d2f4540091a8483a44813376d7cf6c61a43ff833bb2390a014672cd6`

## Summary of Changes

1. **`@once const` lowering (`crates/slime-migrate/src/emit_item/once_static.rs`, `emit.rs`, `emit_item.rs`, `emit_expr.rs`):**
   - Lowers `LazyLock<T>` (`once_cell::sync::Lazy`, `once_cell::unsync::Lazy`), private `OnceLock<T>` (`once_cell::sync::OnceCell`) with a unique pure 0-arg `get_or_init(|| init)` and no other uses (including forward references before declaration), and non-const immutable `static` items to `@once\nconst NAME: T = init`.
   - Rewrites `*LAZY_NAME` (non-`unsafe`, unshadowed) to `LAZY_NAME` without `M_DEREF` and `ONCE_NAME.get_or_init(...)` to `ONCE_NAME`.
   - Round 2 fail-closed fixes (all 6 `@rev-beta` adversarial cases `(a)–(f)` plus `(g1)–(g4)` now pass):
     - `OnceUseScanner` tracks enclosing `fn` params (`ItemFn`, `ImplItemFn`, `TraitItemFn`), `for`, `if let`, `while let`, `match` arm bindings, sequential `Stmt::Local` bindings, and `outer_forbidden` passed from `emit_block_with_prelude`; validates `is_pure_static_init(&cl.body, &enclosing_locals)` at every `get_or_init` site (fixes `(a)` module-level param capture and `(b)` block-local capture declared after `static`).
     - Requires `Visibility::Inherited` for `OnceLock` in both `collect_once_lock_inits_in_items` and `plan_static_item` (fixes `(c)` `pub static` `OnceLock`).
     - `PurityChecker` recursively inspects `Expr::Macro` `TokenStream` identifiers and `format!` string/raw-string `{ident...}` placeholders against `forbidden` and `"self"` (fixes `(d)` `format!("{secret}")` capture).
     - `collect_once_lock_inits_in_items` and `visit_stmts_in_order` visit `ist.expr` on every `Item::Static` (fixes `(e)` cross-`static` `.get()`).
     - `is_once_eligible_slime_ty` transitively checks workspace struct/enum fields via `index.copy_field_tys` with cycle guarding (fixes `(f)` `LazyLock<HasMutex>`, and conservatively flags cross-crate `SourceMap` in `slime-hir/src/std_imports.rs`).

2. **Capturing `FnMut` parameter & call-site lowering (`src/index.rs`, `src/emit_item.rs`, `src/emit_expr.rs`):**
   - Lowers only `f: &mut impl FnMut(...)` to `mut f: FnMut(...)` and forwards `mut ` on closure / bare identifier arguments passed to `&mut impl FnMut(...)` parameters.
   - **Round 2 Blocker 1 fix:** by-value `mut f: impl FnMut(...)` copies/moves the closure in Rust, whereas borrowing `mut f: FnMut(...)` silently mutated the caller's closure (`rustc: a=15 b=11` vs Round 1 Slime `a=15 b=16`). Reverted by-value `mut f: impl FnMut(...)` in both `translate_impl_fn_param` and `is_impl_fn_mut_ty` (and restored `by_val_mut_stays_flagged` in `helium_z01_slime26.rs` and `helium2_z01_phase2.rs`). Verified Slime has no `closure.clone()` (`E0310: no method named clone found for type fn(i32) -> _`), so keeping it fail-closed (`M_IMPL_TRAIT` + Slime `E0407: use of moved value f`) is the only sound option without nerfing.
   - **Round 2 Blocker 2 fix:** `CrateIndex::collect_items` computes `collect_shadowed_fn_traits` (made `pub(crate)` in `emit_item.rs`) and passes it into `index_call_modes` / `is_impl_fn_mut_ty`, inserting `fn_mut_params` unconditionally for sound cross-file ambiguity merging so shadowed `FnMut` traits never insert `mut ` at call sites.
   - Un-`mut` by-value `f: impl FnMut(...)`, return-position `impl Fn`, `+ Send` multi-bounds, and shadowed trait names stay flagged `M_IMPL_TRAIT`.

3. **Const fixed-width casts, enum glob/variant imports, and `to_owned` inference (`src/emit_expr.rs`, `src/emit_item.rs`, `src/index.rs`):**
   - Folds fixed-width integer literal casts (`i8..i128`, `u8..u128`, excluding `isize`/`usize`) with exact two's-complement wrap when `in_const_expr` is true.
   - **Round 2 Blocker 4 fix:** added `enum_explicit_variants: BTreeSet<String>` (saved/restored in `emit_mod`) so explicit `use Other::Red;` overrides earlier `use Color::*;`, later globs never override explicit imports, and non-enum explicit `use` removes/blocks shadowed glob variants. Restricted enum glob/variant expansion to crate-local paths (`crate.*`, `self.*`, `super.*`, `file_local_names`, or `known_modules`) so external `use ext_dep::Color::Red;` is never hijacked to local `Color.Red`.
   - Recognizes `std::env::consts::{OS, ARCH, FAMILY, EXE_EXTENSION, EXE_SUFFIX, DLL_PREFIX, DLL_SUFFIX, DLL_EXTENSION}` as `"str"` and filters `"unknown"` on `unwrap_or` / `unwrap_or_else` before falling back to arg/closure type. `&[u8]::to_owned()` stays flagged `M_TO_OWNED`.

4. **Cross-directory cycle breaking & extracted-helper broadcast (`src/lib.rs`, `src/emit_item.rs`):**
   - Bumped `collect_local_dep_indices` depth limit from `3` to `8`; added `chain_crate_use_rewrite` / `chain_crate_use_rewrite_prefix` (up to 8 hops).
   - Broadcasts `tgt_mod.{nm} -> crate.{shared_dot}.{nm}` to crate `src/` files AND rewrites already-extracted `res.extracted_files` via `rewrite_extracted_use_imports` (updated in Round 2 with brace-depth-aware `split_top_level_commas` per `@rev-beta`'s non-blocking note).
   - Fixed the `slime-mir` / `slime-interop` `E0212` regression: `slime-mir` has `0 E0212/E0210/E0203/E0202` (`40` errs), `slime-interop` has `3` errs.

## Verification Commands & Results (Round 2 @ `6957e3ae`)

```sh
cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings
# CLIPPY_R2_OK (0 warnings, 0 errors)

SLIME_BIN=<release-slime> SLIME_MIGRATE_BIN=<release-slime-migrate> \
  cargo test --locked --offline -p slime-migrate --no-fail-fast
# bins=66 passed=257 failed=2 ignored=0:
#   1. blind_fn_mut_by_val_copy_move_closure_matches_rustc (expected fail-closed: M_IMPL_TRAIT + E0407;
#      test_rev_beta_blind_z01_phase2.rs kept verbatim and unmodified — 7/8 pass)
#   2. error_and_contradictory_json_must_report_nonzero_diagnostics (parallel load flake;
#      z01_review_spruce_w1j_adversarial passed 2/2 standalone right after)

for py in crates/slime-migrate/tests/*.py; do
  CARGO_TARGET_DIR=<target> SLIME_BIN=<release-slime> SLIME_MIGRATE_BIN=<release-slime-migrate> python3 "$py"
done
# PY_FAIL=0 (9/9 scripts passed)
```

*(Note: 5 pre-existing tests look for `debug/slime` alongside `slime-migrate` instead of reading `SLIME_BIN`; full `--no-fail-fast` ran with a temporary `debug/slime -> release/slime` symlink removed immediately via `trap`.)*

### Live Parity vs `rustc`

- `helium2_z01_phase2` (`6/6`): `live_parity_once_const_fn_mut_const_cast_and_enum_import_vs_rustc` translates with `0` diagnostics and matches `rustc == VM == JIT == Native` (Mach-O dev artifact `50,544` B raw, `8,672` B code).
- `test_rev_beta_blind_z01_phase2` (`7/8` verbatim; unmodified):
  - PASS (7): `blind_fn_mut_ref_mut_live_parity_and_negatives`, `blind_fn_mut_shadowed_trait_does_not_insert_mut_at_call_site`, `blind_once_static_positive_live_parity`, `blind_once_static_adversarial_must_fail_closed` (`(a)–(g4)`), `blind_const_fixed_width_wrapping_casts_match_rustc`, `blind_enum_glob_scoping_and_override` (`(a)–(c)`), `blind_sibling_cycle_extracted_use_rewrite_handles_nested_braces`.
  - Fail-closed note (1): `blind_fn_mut_by_val_copy_move_closure_matches_rustc` now emits `M_IMPL_TRAIT` on `apply_by_val` and Slime rejects `E0407: use of moved value f` rather than silently printing `a=15 b=16` (vs `rustc` `a=15 b=11`). Slime rejects `f.clone()` on closures with `E0310`.

## `SLIME-26` Results (`f69e87a5` + `6957e3ae`)

| Metric | Base `64783de0` | Phase 1 `da0fdeb0` | Round 1 `5d58e715` | Round 2 `6957e3ae` | Delta vs Base |
| --- | ---: | ---: | ---: | ---: | ---: |
| Clean prod functions | `11,086 / 14,738` | `11,602 / 14,738` | `11,682 / 14,765` | `11,647 / 14,765` | `+561` clean |
| Clean prod % | `75.22%` | `78.72%` | `79.12%` | `78.88%` | `+3.66 pp` |
| `trusted_only_dirty_prod` | `97` | `137` | `137` | `137` | `+40` |
| `M_IMPL_TRAIT` dirty prod | `255` | `234` | `145` | `189` | `-66` |
| `M_STATIC` dirty prod | — | — | `14` | `17` | — |
| `M_TO_OWNED` dirty prod | `248` | `198` | `199` | `199` | `-49` |
| `slime_check_ok` | `0 / 26` | `0 / 26` | `0 / 26` | `0 / 26` | `0` |

*(Round 2 moved 35 prod functions back to fail-closed: 44 `M_IMPL_TRAIT` by-value/shadowed `FnMut` sites + 3 `M_STATIC` sites including `slime-hir`'s cross-crate `OnceLock<SourceMap>` `INDEXED`.)*

### Top `dirty_prod_by_diag` (`SLIME-26`, Round 2)

| Diagnostic | Count | Diagnostic | Count |
| --- | ---: | --- | ---: |
| `M_DEREF` | 897 | `M_UNSUPPORTED_PAT` | 53 |
| `M_LOSSY_CAST` | 694 | `M_CFG_ATTR` | 46 |
| `M_CLONED_COPIED` | 640 | `M_MACRO_UNEXPANDED` | 40 |
| `M_FORMAT_SPEC` | 327 | `M_CFG_MACRO` | 39 |
| `M_RAW_PTR` | 233 | `M_AMBIGUOUS_NOT` | 38 |
| `M_TO_OWNED` | 199 | `M_UNINIT_LET` | 34 |
| `M_IMPL_TRAIT` | 189 | `M_ASYNC` | 20 |
| `M_MUT_ITER` | 184 | `M_CHAR_API` | 18 |
| `M_DYN_TRAIT` | 142 | `M_STATIC` | 17 |
| `M_SHARED_PTR` | 110 | `M_CAST` / `M_EPRINT` / `M_DISPLAY` | 12 each |
| `M_BLOCK_IMPORT` | 102 | `M_QUALIFIED_PATH` | 11 |
| `M_UNSAFE` | 56 | `M_SYNC_WRAPPER` | 7 |

### Per-Crate `SLIME-26` Breakdown (Round 2)

| Crate | Clean Prod | Trusted-only | `slime check` Errors |
| --- | ---: | ---: | --- |
| `slime-app` | 106 / 119 | 0 | 7 (`E0211:3, E0321:4`) |
| `slime-check` | 588 / 817 | 0 | 552 (`E0202:490, E0203:59, E0210:3`) |
| `slime-cli` | 1,204 / 1,625 | 0 | 1,076 (`E0202:566, E0203:490, E0210:11, E0212:6, E0211:3`) |
| `slime-cranelift` | 427 / 848 | 119 | 86 (`E0202:80, E0212:2, E0211:2, E0203:2`) |
| `slime-db` | 366 / 501 | 0 | 731 (`E0202:620, E0203:104, E0210:4, E0212:3`) |
| `slime-debug` | 248 / 299 | 0 | 183 (`E0202:79, E0212:1, E0203:103`) |
| `slime-diagnostics` | 182 / 200 | 0 | 284 (`E0310:120, E0409:42, E0211:30, E0306:30, ...`) |
| `slime-fuzz` | 130 / 153 | 0 | 3 (`E0321:2, E0324:1`) |
| `slime-gpu` | 555 / 654 | 0 | 77 (`E0202:77`) |
| `slime-hir` | 184 / 233 | 0 | 6 (`E0321:4, E0320:2`; `INDEXED` `OnceLock<SourceMap>` fail-closed) |
| `slime-interop` | 645 / 755 | 0 | 3 (`E0203:1, E0202:2`) |
| `slime-io` | 361 / 420 | 0 | 11 (`E0210:1, E0211:3, E0321:3, E0324:4`) |
| `slime-llvm` | 706 / 841 | 0 | 21 (`E0203:20, E0212:1`) |
| `slime-lower` | 831 / 1,049 | 0 | 621 (`E0202:526, E0203:90, E0210:4, E0212:1`) |
| `slime-lsp` | 73 / 100 | 0 | 1,298 (`E0202:1179, E0203:115, E0212:3, E0210:1`) |
| `slime-math` | 187 / 222 | 0 | 39 (`E0211:7, E0321:32`) |
| `slime-mir` | 1,070 / 1,316 | 0 | 40 (`E0211:9, E0324:11, E0321:20`; `0 E0212/E0210/E0203/E0202`) |
| `slime-net` | 475 / 553 | 0 | 28 (`E0202:28`) |
| `slime-pkg` | 345 / 422 | 0 | 624 (`E0202:528, E0203:90, E0210:4, E0212:2`) |
| `slime-replay` | 1,291 / 1,512 | 0 | 158 (`E0202:79, E0212:1, E0203:78`) |
| `slime-stdlib` | 5 / 7 | 0 | 5 (`E0321:3, E0320:2`) |
| `slime-store` | 426 / 549 | 0 | 39 (`E0211:37, E0324:1, E0321:1`) |
| `slime-syntax` | 409 / 428 | 0 | 1 (`E0321:1` — `EMPTY` captures `self.file`) |
| `slime-tasks` | 266 / 347 | 1 | 35 (`E0210:1, E0211:17, E0321:7, E0324:8, E0320:2`) |
| `slime-vm` | 480 / 673 | 0 | 78 (`E0202:77, E0212:1`) |
| `slime-wasm` | 87 / 122 | 17 | 671 (`E0202:486, E0203:180, E0210:4, E0212:1`) |

## `CRATES-20` Results (Round 2, Offline Local Cargo Cache)

Aggregate: **`934 / 1,299` (`71.90%`)**, `trusted_only=136`, `slime_check_ok=0/20`.

| Crate | Clean Prod | Trusted-only | `slime check` Errors |
| --- | ---: | ---: | --- |
| `adler2-2.0.1` | 12 / 14 | 0 | 3 (`E0211:3`) |
| `base64-0.22.1` | 169 / 189 | 0 | 1 (`E0212:1` — `encode <-> engine`) |
| `byteorder-1.5.0` | 95 / 157 | 28 | 21 (`E0202:11, E0210:10`) |
| `crc32fast-1.5.0` | 29 / 39 | 3 | 1 (`E0211:1`) |
| `data-encoding-2.12.0` | 55 / 76 | 0 | 24 (`E0210:1, E0211:5, E0321:18`; `0 E0202`) |
| `either-1.19.0` | 157 / 174 | 2 | 10 (`E0202:10`; `0 E0203`) |
| `equivalent-1.0.3` | 2 / 2 | 0 | 4 (`E0318:1, E0211:1, E0310:2`) |
| `fixedbitset-0.5.9` | 102 / 189 | 54 | 13 (`E0211:4, E0202:9`) |
| `foldhash-0.2.0` | 52 / 62 | 3 | 2 (`E0211:1, E0212:1`) |
| `glob-0.3.4` | 28 / 36 | 0 | 10 (`E0210:3, E0211:7`; `0 E0202`) |
| `hex-0.4.3` | 15 / 24 | 0 | 6 (`E0202:6`) |
| `hmac-0.13.0` | 26 / 30 | 0 | 51 (`E0202:51`) |
| `itoa-1.0.19` | 5 / 24 | 10 | 2 (`E0202:2`) |
| `leb128-0.2.7` | 8 / 13 | 0 | 3 (`E0211:3`) |
| `lru-slab-0.1.3` | 28 / 34 | 0 | 13 (`E0211:12, E0321:1`) |
| `md-5-0.11.0` | 13 / 17 | 1 | 21 (`E0202:21`) |
| `percent-encoding-2.3.2` | 18 / 26 | 1 | 19 (`E0211:7, E0320:5, E0321:7`) |
| `semver-1.0.28` | 70 / 92 | 11 | 10 (`E0203:4, E0202:6`) |
| `sha2-0.10.9` | 29 / 72 | 23 | 31 (`E0202:31`) |
| `strsim-0.11.1` | 21 / 29 | 0 | 3 (`E0211:3`) |

## Open Gaps (Why `>= 90%` and `slime_check_ok > 0` Remain Open)

- **By-value `mut f: impl FnMut` copy semantics:** Slime does not support `closure.clone()` (`E0310`) or implicit `Copy` closure duplication, so `slime-migrate` intentionally keeps by-value `mut f: impl FnMut` flagged `M_IMPL_TRAIT` and emits `take f: FnMut(...)`, which Slime rejects with `E0407` on post-move reuse instead of silently miscompiling.
- **`slime-syntax` (`1` error):** `parser.rs` declares `static EMPTY: OnceLock<Token> = OnceLock::new(); EMPTY.get_or_init(|| self.eof_token())`, capturing `self.file`. `slime-hir` and `slime-stdlib` inherit `EMPTY`, plus `OUT_DIR/std_blobs.rs` (`STD_MODULE_COUNT`), and `slime-hir`'s cross-crate `OnceLock<SourceMap>` (`INDEXED`) stays fail-closed.
- **`base64` (`1` error):** `encode::encode_with_padding<E: Engine>` and `trait Engine`'s default `encode` method are mutually recursive across two modules (`E0212: encode -> engine -> encode`).
- **`slime-mir` (`40` errors):** `0` module-graph errors; remaining errors are missing trait/method support (`Error`/`Display`/`PartialEq`/`Hash`), `E0324` unsupported block items (11), and `E0321` const expressions (20).
- **`slime-llvm` (`21` errors):** `#[path = "ops/mod.rs"]` module remapping in `emit.rs` is not yet handled.
- **`CRATES-20` remaining `slime check` errors:** `Display`/`Error`/`From`/const tables, `#[cfg(target_has_atomic = "8")]` duplicate `mod global` in `foldhash`, optional `serde` in `either`, and missing external crates.
- **`SLIME-26` `>= 90%` target (`11,647 / 14,765 = 78.88%`):** reaching 90% without nerfing requires further sound lowering of `M_DEREF` (897), `M_LOSSY_CAST` (694), `M_CLONED_COPIED` (640), `M_FORMAT_SPEC` (327), `M_TO_OWNED` (199), `M_IMPL_TRAIT` (189), `M_MUT_ITER` (184), and `M_BLOCK_IMPORT` (102); genuine boundaries (`M_RAW_PTR:233`, `M_DYN_TRAIT:142`, `M_SHARED_PTR:110`, `M_UNSAFE:56`, `M_UNSUPPORTED_PAT:53`, `M_CFG_ATTR:46`, `M_MACRO_UNEXPANDED:40`, `M_CFG_MACRO:39`) must stay flagged.
- **Platform:** verified on macOS arm64 only; Linux and Windows CI runs are not part of this branch.
