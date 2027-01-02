# Z01 Phase 2 (`helium2-z01-phase2`) Evidence

- **Order / Track:** Z01 Phase 2 (`slime-migrate` wiring for `@once const` and capturing `FnMut`, `const` cast folding, enum glob/variant expansion, `to_owned` inference, and extracted-helper broadcast cycle breaking)
- **Base commit:** `f69e87a58ee7e8936bdd0050b067772c4464fb3b` (`origin/v0.1.0/fix/helium-v2-staging`, 15 tracks staged incl. `z01-lang` and Phase 1 `5ee8b121`)
- **Branch:** `v0.1.0/fix/helium2-z01-phase2`
- **Commits:**
  - `5d58e71509d167bed4be6bc2412661a833915e19` — `slime-migrate: wire @once const, capturing FnMut, const casts, enum globs, and extracted-helper broadcast` (`crates/slime-migrate/src/{emit,emit_expr,emit_item,index,lib}.rs`, `crates/slime-migrate/src/emit_item/once_static.rs`, `crates/slime-migrate/tests/helium2_z01_phase2.rs`)
  - `bc7d0d7681946513ec640c042692358a06697ffc` — `slime-migrate: update two outdated pre-FnMut assertions backed by live slime proof` (`crates/slime-migrate/tests/helium_z01_slime26.rs`, `crates/slime-migrate/tests/z01_review_helium_slime26.rs`)
  - Evidence commit adds this file.
- **Machine:** `Darwin 27.3.0 arm64` (macOS arm64 only; Linux/Windows not run in this track)
- **Tools:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `llvm-config 23.1.8`, `Python 3.15.3`
- **Slime reference binary:** release build of `f69e87a58ee7e8936bdd0050b067772c4464fb3b` (`SLIME_BIN`)
- **Release binary size (`target/release/slime-migrate`):** `4,496,592` bytes (Phase 1 `da0fdeb0` in `helium2-z01-migrate.md` reported `4,189,648` bytes; `+306,944` B / `+7.3%` for `@once const`, `FnMut` index/forwarding, `const` cast folding, enum glob expansion, and extracted-helper broadcast rewriting)
- **Artifact hashes (JSON outputs kept out of Git):**
  - `p2_s26_final.json` (`5d58e715`, `SLIME-26`): `cb6ca9a21ead3836e07e766ee53fb23d16125066cac78b5a4d0390b1e66a92f8`
  - `p2_c20_final.json` (`5d58e715`, `CRATES-20`): `d36eb3c7d2f4540091a8483a44813376d7cf6c61a43ff833bb2390a014672cd6`

## Summary of Changes

1. **`@once const` lowering (`crates/slime-migrate/src/emit_item/once_static.rs`, `emit.rs`, `emit_item.rs`, `emit_expr.rs`):**
   - Lowers `LazyLock<T>` (`once_cell::sync::Lazy`, `once_cell::unsync::Lazy`), `OnceLock<T>` (`once_cell::sync::OnceCell`) with a unique pure 0-arg `get_or_init(|| init)` and no other uses (including forward references before declaration), and non-const immutable `static` items to `@once\nconst NAME: T = init`.
   - Rewrites `*LAZY_NAME` (non-`unsafe`, unshadowed) to `LAZY_NAME` without `M_DEREF` and `ONCE_NAME.get_or_init(...)` to `ONCE_NAME`.
   - Fails closed (retaining `M_STATIC` / `M_STATIC_MUT`) on `static mut`, views/`str`/slices/raw pointers/`Box`/`Arc`/`Rc`/`Mutex`/`RwLock`/`Atomic*`/`Cell`/`RefCell`/`Cow`/`PathBuf`/`File`/`Chan`/`Lock`/`Secret`/generics, `self` or enclosing local captures (including `slime-syntax`'s `EMPTY.get_or_init(|| self.eof_token())`), dual `get_or_init`, `.set`/`.get_mut`/`.take`/`.into_inner`, and `await`/`try`/`unsafe`.

2. **Capturing `FnMut` parameter & call-site lowering (`src/index.rs`, `src/emit_item.rs`, `src/emit_expr.rs`):**
   - Added `fn_mut_params: BTreeMap<(String, String), Option<Vec<bool>>>` to `CrateIndex` (populated via `is_impl_fn_mut_ty`, merged in `merge_from`).
   - Lowers `f: &mut impl FnMut(...)` and `mut f: impl FnMut(...)` to `mut f: FnMut(...)`, and forwards `mut ` on closure and bare identifier arguments passed to `mut f: FnMut(...)` parameters.
   - Keeps un-`mut` by-value `f: impl FnMut(...)`, return-position `impl Fn`, `+ Send` multi-bounds, and shadowed trait names flagged `M_IMPL_TRAIT`.
   - Separate commit `bc7d0d76` updates the two pre-`z01-lang` `FnMut` assertions in `helium_z01_slime26.rs` (`apply_ref_mut`, `apply_by_val_mut`, plus new negative `fn_mut_no_mut_stays_flagged`) and `z01_review_helium_slime26.rs` (`e` clean, `must_flag = 2`), verified with live VM/JIT execution (`a=13 b=18 acc=18` on both backends).

3. **Const fixed-width casts, enum glob/variant imports, and `to_owned` inference (`src/emit_expr.rs`, `src/emit_item.rs`, `src/index.rs`):**
   - When `in_const_expr` is true (`Item::Const`), folds fixed-width integer literal casts (`i8..i128`, `u8..u128`, excluding `isize`/`usize`) with exact two's-complement wrap (e.g. `0x9e37_79b9_7f4a_7c15_u64 as i64` → `-7046029254386353131i64`).
   - Expands crate-local `use Enum.*`, private `use Enum.{V1, V2}`, and private `use Enum.V1` (not in `known_modules` and not `std`/`core`/`alloc`) into `enum_glob_variants` (`Variant -> Enum.Variant`) applied in `Expr::Path` and `render_pat`.
   - Recognizes `std::env::consts::{OS, ARCH, FAMILY, EXE_EXTENSION, EXE_SUFFIX, DLL_PREFIX, DLL_SUFFIX, DLL_EXTENSION}` as `"str"` and filters `"unknown"` on `unwrap_or` / `unwrap_or_else` before falling back to arg/closure type. `&[u8]::to_owned()` stays flagged `M_TO_OWNED`.

4. **Cross-directory cycle breaking & extracted-helper broadcast (`src/lib.rs`, `src/emit_item.rs`):**
   - Bumped `collect_local_dep_indices` depth limit from `3` to `8`.
   - Added `chain_crate_use_rewrite` / `chain_crate_use_rewrite_prefix` (up to 8 hops) in `emit_item.rs`.
   - When `plan_sibling_cycle_breaks` extracts `pub_names` into a crate-root shared module (`parent_dir == "src"`), broadcasts `tgt_mod.{nm} -> crate.{shared_dot}.{nm}` to crate `src/` files AND rewrites already-extracted `res.extracted_files` via `rewrite_extracted_use_imports`.
   - Caught and fixed a real `slime-mir` / `slime-interop` regression where `ops/_table_shared.slime` (extracted before `_semantics_shared.slime`) retained `use crate.semantics.BackendKind` and caused `E0212: ir -> ops -> ops.check -> ops._table_shared -> semantics -> semantics.verify -> ir`. After the fix, `slime-mir` has `0 E0212, 0 E0210, 0 E0203, 0 E0202` (`40` errors: `9 E0211`, `11 E0324`, `20 E0321`), and `slime-interop` is back to `3` errors (`1 E0203`, `2 E0202`). Covered by new regression test `root_shared_broadcast_rewrites_already_extracted_subdir_helper`.

## Verification Commands & Results

```sh
cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings
# 0 warnings, 0 errors

SLIME_BIN=<release-slime> SLIME_MIGRATE_BIN=<release-slime-migrate> \
  cargo test --locked --offline -p slime-migrate --no-fail-fast
# 73 test binaries, 260 passed, 0 failed, 0 ignored (incl. test_rev_beta_blind_z01_migrate 7/7,
# helium2_z01_phase2 6/6, helium2_z01_migrate 9/9, helium_z01_slime26, z01_review_helium_slime26)

for py in crates/slime-migrate/tests/*.py; do
  CARGO_TARGET_DIR=<target> SLIME_BIN=<release-slime> SLIME_MIGRATE_BIN=<release-slime-migrate> python3 "$py"
done
# PY_FAIL=0 (9/9 scripts passed)
```

*(Note: 5 pre-existing tests look for `debug/slime` alongside `slime-migrate` instead of reading `SLIME_BIN`; the full suite was run with a temporary `debug/slime -> release/slime` symlink removed immediately after via `trap`.)*

### Live Parity vs `rustc`

- `helium2_z01_phase2::live_parity_once_const_fn_mut_const_cast_and_enum_import_vs_rustc`: translates `LazyLock`, `OnceLock`, `const` `u64 as i64`, `use Kind::{Zero, Val}`, and capturing `&mut impl FnMut` with `0` migrator diagnostics, verifies exact stdout match `rustc == VM == JIT == Native` (Mach-O dev artifact `50,544` B raw, `8,672` B code).
- Live `FnMut` control for commit `bc7d0d76`: `apply_ref_mut(mut f: FnMut(i32) -> i32, ...)` and `apply_by_val_mut(mut f: FnMut(i32) -> i32, ...)` both print `a=13 b=18 acc=18` on VM and JIT.

## `SLIME-26` Results (`f69e87a5` + `5d58e715`)

| Metric | Base `64783de0` | Phase 1 `da0fdeb0` | Phase 2 `5d58e715` | Delta vs Base |
| --- | ---: | ---: | ---: | ---: |
| Clean prod functions | `11,086 / 14,738` | `11,602 / 14,738` | `11,682 / 14,765` | `+596` clean |
| Clean prod % | `75.22%` | `78.72%` | `79.12%` | `+3.90 pp` |
| `trusted_only_dirty_prod` | `97` | `137` | `137` | `+40` |
| `M_IMPL_TRAIT` dirty prod | `255` | `234` | `145` | `-110` |
| `M_TO_OWNED` dirty prod | `248` | `198` | `199` | `-49` |
| `slime_check_ok` | `0 / 26` | `0 / 26` | `0 / 26` | `0` |

*(Total prod function count increased from `14,738` at `64783de0` to `14,765` at `f69e87a5` due to staged compiler changes between `64783de0` and `f69e87a5`.)*

### Top `dirty_prod_by_diag` (`SLIME-26`)

| Diagnostic | Count | Diagnostic | Count |
| --- | ---: | --- | ---: |
| `M_DEREF` | 897 | `M_UNSUPPORTED_PAT` | 53 |
| `M_LOSSY_CAST` | 694 | `M_CFG_ATTR` | 46 |
| `M_CLONED_COPIED` | 640 | `M_MACRO_UNEXPANDED` | 40 |
| `M_FORMAT_SPEC` | 327 | `M_CFG_MACRO` | 39 |
| `M_RAW_PTR` | 233 | `M_AMBIGUOUS_NOT` | 38 |
| `M_TO_OWNED` | 199 | `M_UNINIT_LET` | 34 |
| `M_MUT_ITER` | 184 | `M_ASYNC` | 20 |
| `M_IMPL_TRAIT` | 145 | `M_CHAR_API` | 18 |
| `M_DYN_TRAIT` | 143 | `M_STATIC` | 14 |
| `M_SHARED_PTR` | 110 | `M_CAST` / `M_EPRINT` / `M_DISPLAY` | 12 each |
| `M_BLOCK_IMPORT` | 102 | `M_QUALIFIED_PATH` | 11 |
| `M_UNSAFE` | 56 | `M_SYNC_WRAPPER` | 7 |

### Per-Crate `SLIME-26` Breakdown

| Crate | Clean Prod | % | Trusted-only | Rust LOC | `slime check` Errors |
| --- | ---: | ---: | ---: | ---: | --- |
| `slime-app` | 106 / 119 | 89.08% | 0 | 3,578 | 7 (`E0211:3, E0321:4`) |
| `slime-check` | 589 / 817 | 72.09% | 0 | 64,294 | 552 (`E0202:490, E0203:59, E0210:3`) |
| `slime-cli` | 1,207 / 1,625 | 74.28% | 0 | 163,335 | 1,074 (`E0202:564, E0203:490, E0210:11, E0212:6, E0211:3`) |
| `slime-cranelift` | 427 / 848 | 50.35% | 119 | 51,666 | 86 (`E0202:80, E0212:2, E0211:2, E0203:2`) |
| `slime-db` | 368 / 501 | 73.45% | 0 | 33,034 | 731 (`E0202:620, E0203:104, E0210:4, E0212:3`) |
| `slime-debug` | 248 / 299 | 82.94% | 0 | 17,140 | 181 (`E0202:77, E0212:1, E0203:103`) |
| `slime-diagnostics` | 182 / 200 | 91.00% | 0 | 6,135 | 284 (`E0310:120, E0409:42, E0211:30, E0306:30, ...`) |
| `slime-fuzz` | 130 / 153 | 84.97% | 0 | 9,765 | 3 (`E0321:2, E0324:1`; down from 6) |
| `slime-gpu` | 556 / 654 | 85.02% | 0 | 51,376 | 77 (`E0202:77`) |
| `slime-hir` | 186 / 233 | 79.83% | 0 | 15,068 | 5 (`E0321:3, E0320:2`; down from 6) |
| `slime-interop` | 645 / 755 | 85.43% | 0 | 66,426 | 3 (`E0203:1, E0202:2`) |
| `slime-io` | 362 / 420 | 86.19% | 0 | 9,282 | 10 (`E0210:1, E0211:3, E0321:2, E0324:4`; down from 11) |
| `slime-llvm` | 710 / 841 | 84.42% | 0 | 93,667 | 21 (`E0203:20, E0212:1`) |
| `slime-lower` | 832 / 1,049 | 79.31% | 0 | 130,353 | 621 (`E0202:526, E0203:90, E0210:4, E0212:1`) |
| `slime-lsp` | 73 / 100 | 73.00% | 0 | 5,881 | 1,298 (`E0202:1179, E0203:115, E0212:3, E0210:1`) |
| `slime-math` | 187 / 222 | 84.23% | 0 | 7,491 | 39 (`E0211:7, E0321:32`) |
| `slime-mir` | 1,076 / 1,316 | 81.76% | 0 | 84,194 | 40 (`E0211:9, E0324:11, E0321:20`; `0 E0212/E0210/E0203/E0202`) |
| `slime-net` | 476 / 553 | 86.08% | 0 | 26,105 | 28 (`E0202:28`) |
| `slime-pkg` | 346 / 422 | 81.99% | 0 | 32,807 | 624 (`E0202:528, E0203:90, E0210:4, E0212:2`) |
| `slime-replay` | 1,300 / 1,512 | 85.98% | 0 | 79,871 | 156 (`E0202:77, E0212:1, E0203:78`) |
| `slime-stdlib` | 5 / 7 | 71.43% | 0 | 2,554 | 5 (`E0321:3, E0320:2`) |
| `slime-store` | 426 / 549 | 77.60% | 0 | 18,221 | 39 (`E0211:37, E0324:1, E0321:1`) |
| `slime-syntax` | 410 / 428 | 95.79% | 0 | 17,744 | 1 (`E0321:1` — `EMPTY` captures `self.file`) |
| `slime-tasks` | 266 / 347 | 76.66% | 1 | 17,258 | 34 (`E0210:1, E0211:17, E0321:6, E0324:8, E0320:2`) |
| `slime-vm` | 482 / 673 | 71.62% | 0 | 48,150 | 78 (`E0202:77, E0212:1`) |
| `slime-wasm` | 87 / 122 | 71.31% | 17 | 4,485 | 669 (`E0202:484, E0203:180, E0210:4, E0212:1`) |

## `CRATES-20` Results (Offline Local Cargo Cache)

Aggregate: **`934 / 1,299` (`71.90%`)**, `trusted_only=136`, `slime_check_ok=0/20`.

| Crate | Clean Prod | % | Trusted-only | Rust LOC | `slime check` Errors |
| --- | ---: | ---: | ---: | ---: | --- |
| `adler2-2.0.1` | 12 / 14 | 85.71% | 0 | 442 | 3 (`E0211:3`) |
| `base64-0.22.1` | 169 / 189 | 89.42% | 0 | 7,205 | 1 (`E0212:1` — `encode <-> engine`) |
| `byteorder-1.5.0` | 95 / 157 | 60.51% | 28 | 5,567 | 21 (`E0202:11, E0210:10`) |
| `crc32fast-1.5.0` | 29 / 39 | 74.36% | 3 | 1,335 | 1 (`E0211:1`) |
| `data-encoding-2.12.0` | 55 / 76 | 72.37% | 0 | 2,832 | 24 (`E0210:1, E0211:5, E0321:18`; `0 E0202`) |
| `either-1.19.0` | 157 / 174 | 90.23% | 2 | 2,477 | 10 (`E0202:10`; `0 E0203`) |
| `equivalent-1.0.3` | 2 / 2 | 100.00% | 0 | 119 | 4 (`E0318:1, E0211:1, E0310:2`) |
| `fixedbitset-0.5.9` | 102 / 189 | 53.97% | 54 | 3,870 | 13 (`E0211:4, E0202:9`) |
| `foldhash-0.2.0` | 52 / 62 | 83.87% | 3 | 1,128 | 2 (`E0211:1, E0212:1`) |
| `glob-0.3.4` | 28 / 36 | 77.78% | 0 | 1,993 | 10 (`E0210:3, E0211:7`; `0 E0202`) |
| `hex-0.4.3` | 15 / 24 | 62.50% | 0 | 756 | 6 (`E0202:6`) |
| `hmac-0.13.0` | 26 / 30 | 86.67% | 0 | 548 | 51 (`E0202:51`) |
| `itoa-1.0.19` | 5 / 24 | 20.83% | 10 | 541 | 2 (`E0202:2`) |
| `leb128-0.2.7` | 8 / 13 | 61.54% | 0 | 844 | 3 (`E0211:3`) |
| `lru-slab-0.1.3` | 28 / 34 | 82.35% | 0 | 488 | 13 (`E0211:12, E0321:1`) |
| `md-5-0.11.0` | 13 / 17 | 76.47% | 1 | 535 | 21 (`E0202:21`) |
| `percent-encoding-2.3.2` | 18 / 26 | 69.23% | 1 | 694 | 19 (`E0211:7, E0320:5, E0321:7`) |
| `semver-1.0.28` | 70 / 92 | 76.09% | 11 | 3,010 | 10 (`E0203:4, E0202:6`) |
| `sha2-0.10.9` | 29 / 72 | 40.28% | 23 | 2,394 | 31 (`E0202:31`) |
| `strsim-0.11.1` | 21 / 29 | 72.41% | 0 | 1,378 | 3 (`E0211:3`) |

*(Notable shifts on `CRATES-20`: `data-encoding` and `glob` eliminated their `E0202` errors; `either` eliminated its `E0203` errors; `base64` broke `decode -> engine -> decode` cleanly, leaving only mutually recursive `encode <-> engine`.)*

## Open Gaps (Why `>= 90%` and `slime_check_ok > 0` Remain Open)

- **`slime-syntax` (`1` error):** `parser.rs` declares `static EMPTY: OnceLock<Token> = OnceLock::new(); EMPTY.get_or_init(|| self.eof_token())`, capturing `self.file`. This is not a pure `@once const`, so the migrator intentionally keeps `M_STATIC` instead of emitting invalid Slime. `slime-hir` and `slime-stdlib` also inherit `EMPTY` from `slime-syntax`, plus `OUT_DIR/std_blobs.rs` (`STD_MODULE_COUNT`).
- **`base64` (`1` error):** `encode::encode_with_padding<E: Engine>` and `trait Engine`'s default `encode` method are genuinely mutually recursive across two modules (`E0212: encode -> engine -> encode`).
- **`slime-mir` (`40` errors):** `0` module-graph errors; remaining errors are missing trait/method support (`Error`/`Display`/`PartialEq`/`Hash`), `E0324` unsupported block items (11 sites), and `E0321` const expressions (20 sites, e.g. non-const table/matrix initializers).
- **`slime-llvm` (`21` errors):** `#[path = "ops/mod.rs"]` module remapping in `emit.rs` is not yet handled.
- **`CRATES-20` remaining `slime check` errors:** `Display`/`Error`/`From`/const tables, `#[cfg(target_has_atomic = "8")]` duplicate `mod global` in `foldhash`, optional `serde` in `either`, and missing external crates (`digest`, `generic-array`, etc.).
- **`SLIME-26` `>= 90%` target (`11,682 / 14,765 = 79.12%`):** reaching 90% (`13,289`) without nerfing requires further sound lowering of `M_DEREF` (897), `M_LOSSY_CAST` (694), `M_CLONED_COPIED` (640), `M_FORMAT_SPEC` (327), `M_TO_OWNED` (199), `M_MUT_ITER` (184), `M_IMPL_TRAIT` (145), and `M_BLOCK_IMPORT` (102); genuine boundaries (`M_RAW_PTR:233`, `M_DYN_TRAIT:143`, `M_SHARED_PTR:110`, `M_UNSAFE:56`, `M_UNSUPPORTED_PAT:53`, `M_CFG_ATTR:46`, `M_MACRO_UNEXPANDED:40`, `M_CFG_MACRO:39`) must stay flagged.
- **Platform:** verified on macOS arm64 only; Linux and Windows CI runs are not part of this branch.
