# Z01 review closures (`#18`) and migration advances (`helium-z01`)

Branch `v0.1.0/fix/helium-z01` starts from `origin/v0.1.0/fix/jan-first-item-inference`
(`efa06346`), merges `origin/v0.1.0/fix/jan-progress` (`63495054`), and embeds
the independent review fixture `crates/slime-migrate/tests/helium_review_first_item.rs`
from `origin/v0.1.0/review/helium-first-item` (`d90feab8`) verbatim.

## Machine and tool versions

- OS: macOS 27.3.0 arm64 (`Darwin 27.3.0 RELEASE_ARM64_T6050`)
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)`
- Clang/LLVM: `Homebrew clang version 23.1.8`
- Node: `v26.15.1`
- Python: `Python 3.15.3`

## Root-cause fixes

1. **`slime-check` static-view call origin (`#18` blocker 1, `9ce6d5a5` control).**
   In `crates/slime-check/src/layout/aliases.rs::is_static_view_expr`, a call
   `f(args...)` with non-empty `return_loans` previously returned `false` even
   when every borrowed parameter came from a static view (e.g. string literal
   `"é7:abc"` passed to `__migrate_utf8_first(text, ":")`). Inline scrutinees
   `match (Some(first(text, ":")), "")` then failed to mark `part` static and
   emitted `E0409: borrowed view outlives local part`. The checker now returns
   `true` for such calls only when `return_loans.mut_mask == 0`, the return
   type contains a view, and every borrowed parameter index is covered by a
   supplied argument satisfying `is_static_view_expr`. Added standalone
   regression and escape negative controls in
   `crates/slime-check/tests/helium_static_view_call.rs`.
2. **`char` type-alias mismatch (`#18` bug 2).**
   `Emitter::text_pattern` (`crates/slime-migrate/src/emit_expr.rs`) now
   resolves type aliases via `self.index.resolve_type_alias(&pat_ty)` before
   comparing against `"char"`.
3. **`Option::map_or` receivers and early `return` callbacks (`#18` bug 3 + secondary).**
   - `Emitter::infer_simple_expr_type` now recognizes `Some(...)` (and
     qualified `Option`/`std::option::Option`/`core::option::Option` forms) as
     `Option<inner>`, `None` forms as `Option<unknown>`, and unifies
     `Option<T>` with `Option<unknown>` across `if` and `match` arms via
     `unify_simple_expr_type`, unless shadowed by a local or custom `Option`/
     `Some`/`None`.
   - `crates/slime-migrate/src/emit_expr/map_or.rs` now lowers non-`move`,
     non-`async`, single-argument closures containing `return` (with no `?`,
     `yield`, or macro) by binding the rendered closure inside the `Some` arm,
     keeping `return` local to the callback while preserving eager default
     evaluation and `z01_map_or::callback_return_stays_inside_its_closure`.
4. **Parenthesized `String::as_str()` and borrowed `if`/`match`/`block` arguments (`#18` secondary).**
   `crates/slime-migrate/src/emit_expr/utf8.rs` now parenthesizes postfix
   receivers/arguments via `wrap_as_str` and pushes `.as_str()` into
   `if`/`match`/`block` leaf branches when all leaves are borrowed places
   (`all_borrowed_string_leaves`), avoiding `E_MOVE_OUT_OF_BORROW` on `&String`
   arguments without cloning.
5. **`block_imports::qualify` bare `super`/`self`/`crate` globs.**
   `crates/slime-migrate/src/block_imports.rs::qualify` checked only
   `strip_prefix("super.")`, leaving bare `"super"` (after `strip_suffix(".*")`)
   as `<module>.super`. Fixing bare `"crate"`, `"self"`, and `"super"` resolved
   `use super::*;` + block `use HirExprKind::*;` in `slime-hir`, eliminating
   `E0324: unsupported block item` from `slime_hir/src/hir/providers.slime:32`.
6. **Rust 2018 sibling cycle breaking with partial subsets and glob inheritance.**
   `plan_sibling_cycle_breaks` (`crates/slime-migrate/src/lib.rs`) previously
   assumed `mod.rs` parents, skipped `*/mod.rs` targets, rejected whole
   `needed_items` sets when one member touched the cycle, checked unreferenced
   leaves of grouped `use` imports against the cycle, and dropped glob/`extra_header_uses`
   imports when creating `_<stem>_shared.slime`. Fixing those cases broke the
   `autodiff.reverse.checkpoint_borrow <-> autodiff.reverse.checkpoint_multi`
   cycle across `slime-mir`, `slime-interop`, and `slime-llvm`.
7. **`M_DEREF` and `M_TO_OWNED` precision improvements.**
   - Added `entry(k).{or_insert,or_insert_with,or_insert_with_key,or_default}`
     return-value inference and `entry(k).and_modify` closure parameter hints
     in `crates/slime-migrate/src/emit_expr.rs`, eliminating false `M_DEREF`
     flags on proven safe `Map<K, V>` entry references (dropping
     `checkpoint_borrow.rs` from 8 `M_DEREF` to 2, leaving only `!*mutable`).
   - Added `.next()` inference (`Option<str>`) for `rsplit`,
     `split_terminator`, `rsplit_terminator`, `split_inclusive`,
     `split_whitespace`, `split_ascii_whitespace`, and `lines`, plus type-alias
     resolution in `.to_owned()`.
   - Added regression and negative controls in
     `crates/slime-migrate/tests/helium_z01_closures.rs`.

## Results before and after

- `crates/slime-migrate/tests/helium_review_first_item.rs` (VM + JIT):
  - Before (`efa06346` + `63495054`): `5 passed; 5 failed`
    (`review_text_combo_control_from_9ce6d5a5`,
    `char_alias_delimiter_in_first_split_and_rfind`,
    `option_map_or_constructor_and_block_receiver`,
    `option_map_or_early_return_inside_callback`,
    `find_right_owned_if_expr_argument`).
  - After: **`10 passed; 0 failed`**.
- `z01_review_spruce_w1j_adversarial`: **`2 passed; 0 failed`** (passed on
  this merged base as well).
- Full `cargo test --locked --offline -p slime-migrate --no-fail-fast`:
  **`60` test binaries ok, `220` passed, `0` failed**.
- `slime-check` (`--lib --test c7_review_nested_from --test helium_static_view_call`):
  **`35` passed, `0` failed** (`31` lib + `2` `c7_review_nested_from` + `2` `helium_static_view_call`).
- Scoped strict Clippy (`-D warnings`):
  - `slime-migrate --lib --bins` + 9 targeted test suites: **pass (0 warnings)**.
    (Full `--all-targets` hits pre-existing `missing_docs` on
    `tests/review_display_routes.rs` and `tests/review_constant_powers.rs`.)
  - `slime-check --no-deps --lib --test helium_static_view_call`: **pass (0 warnings)**.
- Four-engine parity (`probe.rs` covering `9ce6d5a5` control, `Ch = char` alias
  in `split().next()` and `rfind()`, block/`Some` `map_or` eager evaluation
  order, and early `return` inside `map_or` callback):
  - `vm`: `42`
  - `jit`: `42`
  - `native`: `42`
  - `wasm`: `42`, `trap: 0`, `5,545` bytes
- `slime-hir` (`--check-rust` + `slime check --offline`):
  - Before (`efa06346` + `63495054`): `4` errors (`E0324` in `providers.slime` + 3× `E0321` `OnceLock`).
  - After: **`3` errors** (only the 3 `E0321` `OnceLock` statics remain; `final-hir.log` SHA-256 `2208fba7708a75f7e60cc54c7a157cd6c4cc861d205454d9a2849ae753ed5ad5`).
- `slime-mir` / `slime-interop` / `slime-llvm` (`slime check --offline`):
  - Before: `autodiff.reverse.checkpoint_borrow -> checkpoint_multi -> checkpoint_borrow` (`E0212`).
  - After: that cycle is removed in all three crates (now exposing the separate mutually recursive `borrow.checks <-> borrow.drops` cycle, `slime-mir`: `1` error, `slime-interop`: `8` errors, `slime-llvm`: `16` errors).
- `SLIME-26` batch scan (`slime-migrate --release`, note: run just before the
  final `extra_header_uses` glob-inheritance edit in `plan_sibling_cycle_breaks`,
  which does not change `M_*` diagnostic counts):
  - Before (`slime26-rel.json`, SHA-256 `f8c97d501d7217038f0fbdeaf1b301309bd3134607263120fa9abf74533838d2`):
    `10,879 / 14,616` clean prod fns (`74.43%`), `trusted_only_dirty_prod = 90`,
    `slime_check_ok = 0/26`, `M_DEREF = 3,789` (`1,161` dirty prod), `M_LOSSY_CAST = 3,189` (`858` dirty prod).
  - After (`slime26-after.json`, SHA-256 `d32c29450b7cd71365525b5cbe3f5734e5882c35e07270b9fe45bf0ba343fe44`):
    **`10,896 / 14,616` clean prod fns (`74.55%`, `+17` / `+0.12 pp`)**,
    `trusted_only_dirty_prod = 90`, `slime_check_ok = 0/26`,
    `M_DEREF = 3,727` (`-62`, `1,139` dirty prod / `-22`),
    `M_LOSSY_CAST = 3,188` (`-1`, `857` dirty prod / `-1`).

## Binary size cost

| Artifact | Before (bytes) | After (bytes) | Delta | SHA-256 (after) |
| --- | ---: | ---: | ---: | --- |
| `debug/slime-migrate` | `12,540,096` | `12,601,280` | `+61,184` (`+0.49%`) | `71b4db45bf8766bbbf9f9303f5f10c6f0ef07483f298502e4713186f461579d5` |
| `release/slime-migrate` | not built | `3,904,640` | n/a | `8af751564265828b3f9b20475f72ca4e8e6467ca68b0259ffe36d6c6fdc3fc8d` |
| `debug/slime` | `179,627,424` | `179,627,520` | `+96` (`+0.00%`) | `c483f3c5008c521644ee8f4e28aad254d540ac0b3319cb80fc6bf69c2316bd5d` |

## Still open

- **`OnceLock<T>` statics and static slice storage (`slime-hir` remaining 3 `E0321` errors):**
  Slime itself does not yet define process-global `static` mutable storage or
  a `OnceLock<T>` builtin/stdlib type (only `AtomicU64`/`AtomicBool`).
  Silently dropping `OnceLock` caching into recomputed calls or broken `const`
  would violate semantics/no-nerfs, so `slime-hir` (`INDEXED`),
  `slime-syntax` (`EMPTY`), and `slime-stdlib` (`SOURCE_CACHE`) stay diagnosed
  until Slime adds real once-init static storage.
- **`borrow.checks <-> borrow.drops` (`slime-mir` remaining 1 `E0212` error):**
  Mutually recursive functions in `crates/slime-mir/src/borrow/` carry `#[cfg]`
  attributes, so `glob_cycles.rs` intentionally refuses to relocate them into
  an unconditional sibling.
- **Full `SLIME-26` targets:** `slime_check_ok` remains `0/26`; clean prod
  function rate is `74.55%` vs `90%` target. Remaining top dirty-prod drivers:
  `M_DEREF` (`1,139`), `M_LOSSY_CAST` (`857`), `M_CLONED_COPIED` (`799`),
  `M_FORMAT_SPEC` (`466`), `M_IMPL_TRAIT` (`386`), `M_TO_OWNED` (`248`),
  `M_RAW_PTR` (`220`), `M_MUT_ITER` (`194`), `M_BLOCK_IMPORT` (`169`).
- **Minor follow-ups:** `utf8.rs` invokes `push_as_str_into_branches` after
  `render_call_args` in `render_method_call`; pre-existing `missing_docs`
  warnings remain in `tests/review_display_routes.rs` and
  `tests/review_constant_powers.rs`; `slime-migrate` `SLIME-26` scan was not
  re-run after the last `extra_header_uses` edit (only `slime-hir`,
  `helium_z01_closures`, and the full `slime-migrate` suite were re-run).
- **Host coverage:** macOS arm64 only; Linux/Windows runs, quiet-host speed
  checks, and `OPEN-100` remain open.

## Exact commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.slime-local/targets/helium-z01"
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"

cargo build --locked --offline -p slime-cli -p slime-migrate
cargo build --locked --offline --release -p slime-migrate
cargo clippy --locked --offline -p slime-migrate --lib --bins \
  --test helium_review_first_item --test helium_z01_closures \
  --test z01_ascii --test z01_first_map --test z01_first_text_item \
  --test z01_map_or --test z01_text_predicate --test z01_utf8_boundary \
  --test z01_review_spruce_w1j_adversarial -- -D warnings
cargo clippy --locked --offline --no-deps -p slime-check --lib \
  --test helium_static_view_call -- -D warnings
cargo test --locked --offline -p slime-check --lib \
  --test c7_review_nested_from --test helium_static_view_call
cargo test --locked --offline -p slime-migrate --no-fail-fast

"$CARGO_TARGET_DIR/debug/slime-migrate" file "$CARGO_TARGET_DIR/parity/probe.rs" \
  -o "$CARGO_TARGET_DIR/parity/probe.slime"
"$SLIME_BIN" run --no-record --backend vm "$CARGO_TARGET_DIR/parity/probe.slime"
"$SLIME_BIN" run --no-record --backend jit "$CARGO_TARGET_DIR/parity/probe.slime"
"$SLIME_BIN" run --no-record --backend native "$CARGO_TARGET_DIR/parity/probe.slime"
"$SLIME_BIN" build "$CARGO_TARGET_DIR/parity/probe.slime" --target wasm \
  --out "$CARGO_TARGET_DIR/parity/wasm"

"$CARGO_TARGET_DIR/release/slime-migrate" crate crates/slime-hir \
  -o "$CARGO_TARGET_DIR/final-hir" --check-rust --json > "$CARGO_TARGET_DIR/final-hir.json"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final-hir" --offline > "$CARGO_TARGET_DIR/final-hir.log" 2>&1

"$CARGO_TARGET_DIR/release/slime-migrate" batch "$CARGO_TARGET_DIR/slime26.txt" \
  -o "$CARGO_TARGET_DIR/slime26-after" --json > "$CARGO_TARGET_DIR/slime26-after.json"
```
