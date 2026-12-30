# D02 Evidence — Make everyday syntax effortless

## Summary

- **Work order:** `D02` (`docs/v0.1.0/work/D02.md`)
- **Branch:** `v0.1.0/work/D02-make-everyday-syntax-effortless`
- **Base before PR #64 / PR #65:** `9ce090ad526e6875b45f069454c2fb20a9f443ed` (`origin/v0.1.0/integration`, includes `L01`, PR #62, `S01`, `B01`, PR #63)
- **Baseline probe commit (failing-first on `094b2a55`):** `985d9abc`
- **D02 implementation commit (pre-PR #64 merge, used for isolated D02 compiler size delta):** `6cc722c41baef1c3bbe55e5762e1ddc3a919c61a`
- **PR #64 (`std-prune`) merge commit:** `2242fdeb4e11dff564f6c03206d834e3c9d23928` (`1c110baa480806c585b912ed16882696839fc353`)
- **Fix commit (`std_imports.rs` exhaustive `Defer`/`ErrDefer` arm + `Vec<u8>`/`Vec<u16>` literal coercion):** `09bc8ba3e27b06e72b4a8e7a53ad0f476d9acc6f`
- **PR #65 (`T01`) merge commit:** `7f8a2ef96025a5060a1340f690ed0809e2fc331f` (`269381296a44540aa5ebfa4e60fde3bd742a5610`)

## Machine and Tool Versions

- **OS / CPU:** Darwin 27.3.0 arm64, Apple M5 Max
- **rustc / cargo:** `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **clang / LLD:** Homebrew clang `23.1.8` / Homebrew LLD `23.1.8`
- **node / python3:** `v26.15.1` / `Python 3.15.3`

## Deliverables

1. **Quotes inside `{}` in Edition 0.5 format strings** (`slime-syntax/src/{lexer.rs,lib.rs,parser.rs,forms/expression/format_string.rs}`):
   - Added `lex_with_edition` / `lex_from_with_edition` and context stack `StrCtx::{Interp, Quote, Char}` in `scan_string` (and matching `FmtScan` / `RawScan` stacks in `format_string.rs`) so unescaped `"..."` and `'...'` inside `{}` work in `Edition::V05` while preserving raw escapes (`\"`, `\\`, `\u{...}`), doubled `{{`/`}}`, `\"` JSON literals, and keeping `Edition::V04` unchanged.
2. **`42.to_string()` without suffix or `use std.str.*`** (`slime-check/src/collections.rs`, `slime-lower/src/calls/method.rs`):
   - Widened the inherent `to_string` receiver match to `Ty::Float(_) | Ty::Int(_) | Ty::Bool | Ty::Infer(InferVar { kind: InferKind::Int | InferKind::Float, .. })` and `Type::F32 | Type::F64 | Type::Bool | ty.is_int()` without prematurely locking literal widths (`let x = 42; let s = x.to_string(); let y: u64 = x` still infers `u64`).
3. **Standalone inline modules** (`slime-hir/src/forms/everyday/mod.rs`, `slime-hir/src/lower.rs`):
   - Flattens standalone `mod name { ... }` bodies (when `names.is_empty() && std_module.is_none()`) with mangled internal symbols (`__mod.<prefix>.<name>`), unmangled `extern` names, duplicate module diagnostics (`E0211`), `pub` export propagation and child privacy enforcement, relative `use super.*`, and innermost-first scope insertion so whole-file inline modules resolve cleanly.
4. **Negative hex width**:
   - Already implemented prior to D02 (`R11`); verified unchanged across `i8`/`i16`/`i32`/`i64`/`isize` on W32/W64 and VM, Cranelift JIT, LLVM native, and freestanding Wasm32 (`{-1isize:x}` -> `ffffffff` on W32, `ffffffffffffffff` on W64), plus rejection of negative widths (`{42:-8x}`) and `+`/`0` flags on hex.
5. **`defer` and `errdefer`** (`token.rs`, `ast.rs`, `forms/everyday/mod.rs`, `format/expr.rs`, `slime-hir`, `slime-check`, `slime-lower`, `slime-db`, `slime-cli`):
   - Added `TokenKind::{Defer, ErrDefer}`, `StmtKind::{Defer, ErrDefer}`, `HirStmtKind::{Defer, ErrDefer}`, canonical formatting (`defer <body>\n` / `errdefer <body>\n`, idempotent).
   - Enforced `errdefer` only in `Result`/`Option`-returning functions (or `test` blocks) (`E0313`), rejected `?` (`E0313`), `return`, and escaping `break`/`continue` (`E0314`) inside cleanup bodies, isolated closure scopes, checked `defer`/`errdefer` in `linear.rs`, rejected `defer`/`errdefer` in GPU shaders, and added exhaustive match arms across `slime-hir`, `slime-check`, `slime-lower`, `slime-db`, and `slime-cli` (including `std_imports.rs` after merging PR #64).
   - Snapshot semantics on exit (`tail_snapshot` -> `10`, `ret_snapshot` -> `5`); borrow/move soundness rejects `defer s.clear()` before returning `str from s` and `defer s.push_str(...)` after moving owned `String` return value.
   - `emit_exit_cleanups_for_value` saves/restores `bc.moved_owned` across `ok_bb` and `err_bb`.
6. **Number inference from use + real bug caught by 100-task benchmark** (`slime-lower/src/core/expr_ops.rs`):
   - Verified 27 positive inference cases (arithmetic, reverse propagation, shifts, indexing, `Vec.push`, `Option`, `Result`, `if`, `match`, `for i in 0..n`, `const`, `abs`, `sqrt`, `f64` calls/bins) and 4 rejection cases (unconstrained `5000000000`, conflicting `i64`/`u8`, mixed int/float `1 + 2.0`, negative literal to `u8`).
   - Task `082` (`let v: Vec<u8> = [1, 2, 3]`) exposed a real lowering bug: `lower_array_expr` called `buffer_for_elem(ety)` (unpacked `(U32, None)`) instead of `buffer_type(&Ty::VecList(Box::new(elem_chk)))` (packed `(U32, Some(8))`). Fixed in `09bc8ba3` and covered with a runtime `Vec<u8>`/`Vec<u16>` assertion in `d02_everyday_syntax.rs`.

## Before / After Results

### 1. Failing-First Baseline Probes (`985d9abc` on `094b2a55`)

```bash
cargo test --locked -p slime-lower --test d02_everyday_syntax -- --nocapture
```

Baseline result on unmodified `094b2a55`: 3 passed (`d02_passing_controls`, `d02_negative_hex_width`, `d02_number_inference_from_use_and_ambiguity`), 4 failed (`d02_quotes_inside_format_braces` E0102/E0101, `d02_literal_to_string_without_suffix_or_import` E0310, `d02_standalone_inline_modules` E0323, `d02_defer_and_errdefer` E0101).

### 2. 100 Small Everyday Tasks — Unedited Fresh-Agent First Tries

Two fresh cold-start subagents (`tasks-a`: `001`–`050`, `tasks-b`: `051`–`100`) generated 100 standalone Edition 0.5 programs from `docs/v0.1.0/evidence/orders/D02/tasks100/manifest.json` with no compiler runs and no access to `crates/` or git history. Solutions live unedited in `docs/v0.1.0/evidence/orders/D02/tasks100/solutions/{part_a,part_b}.json`. Note: `manifest.json` explicitly cues the D02 syntax forms (e.g. quotes inside `{}`, `to_string()`, inline `mod`, `defer`/`errdefer`, unsuffixed literals) alongside 10 general everyday tasks (`091`–`100`), and these are LLM agents distinct from the human developer study in `A23`.

```bash
python3 -B docs/v0.1.0/evidence/orders/D02/tasks100/score_tasks100.py \
  --slime <SLIME_BIN> \
  --manifest docs/v0.1.0/evidence/orders/D02/tasks100/manifest.json \
  --solutions docs/v0.1.0/evidence/orders/D02/tasks100/solutions \
  --out <OUT_JSON> \
  --check-native
```

| Group | Before (`9ce090ad`) | After (`6cc722c4`) | After (`09bc8ba3`, final) |
| --- | ---: | ---: | ---: |
| `quotes_in_braces` | 1 / 20 | 20 / 20 | 20 / 20 |
| `to_string_and_fmt` | 8 / 15 | 15 / 15 | 15 / 15 |
| `inline_modules` (package mode, with `slime.toml`) | 14 / 15 | 15 / 15 | 15 / 15 |
| `defer_errdefer` | 0 / 20 | 20 / 20 | 20 / 20 |
| `number_inference` | 19 / 20 | 19 / 20 | 20 / 20 |
| `general_everyday` | 8 / 10 | 9 / 10 | 9 / 10 |
| **Total (`check` + `vm` + `jit` + `native`)** | **50 / 100 (50%)** | **98 / 100 (98%)** | **99 / 100 (99%)** |
| **`fmt --check` idempotence on passing programs** | 50 / 50 | 98 / 98 | 99 / 99 |

- Standalone single-file `inline_modules` (run without `slime.toml`, bypassing `slime-pkg`): **`0 / 15` (`9ce090ad`) -> `15 / 15` (`09bc8ba3`)**.
- Task `098` (general everyday loop formatting) failed on `9ce090ad` (`E0310: no method named to_string found for type i32`) and passed on D02 without prompting for D02 syntax.
- Sole remaining failure in `tasks100`: task `099` (`general_everyday`), whose prompt asked for `'a' as u8` (`as` is not a Slime operator; `E0101`).
- Zero regressions across all 100 tasks (`regressed_ids = []`).

### 3. Frozen 40-Program Everyday Exam (`A04`)

```bash
python3 -B bench/v010/failure-corpus/check_everyday.py --slime <SLIME_BIN> --out <OUT_JSON>
```

| Set | Before (`9ce090ad`, `f153b67f...`) | After (`09bc8ba3`, `12ac1ca7...`) |
| --- | --- | --- |
| `reconstructed_original_16` | `11 / 16` (`check 11/16`; fails: `03, 04, 07, 10, 12`) | `11 / 16` (`check 11/16`; fails: `03, 04, 07, 10, 12`) |
| `new_24` | `19 / 24` (`check 20/24`; fails: `33, 37, 38, 39, 40`) | `19 / 24` (`check 20/24`; fails: `33, 37, 38, 39, 40`) |
| `original_16` | Not scored (0 present, external people check) | Not scored (0 present, external people check) |

Identical pass/fail IDs — zero existing everyday program changed meaning.

### 4. Binary Size and Check Latency

```bash
cargo build --release --locked -p slime-cli --bin slime
stat -f "%z" target/release/slime
shasum -a 256 target/release/slime
slime build hello.slime --release -o <out_dir>
```

| Metric | Before (`9ce090ad`) | D02-only (`6cc722c4`) | After PR #64 + fix (`09bc8ba3`) |
| --- | ---: | ---: | ---: |
| Release `slime` binary (macOS arm64) | `27,224,768 B` (`f153b67f...`) | `27,321,008 B` (`+96,240 B`, `+0.35%`) | `27,982,960 B` (`12ac1ca7...`, includes PR #64 `StdModule.source_no_tests`) |
| Release native `hello` binary | `33,464 B` | `33,464 B` (`0 B`, `0.00%`) | `33,464 B` (`0 B`, `0.00%`) |
| `apps/order_service/slime.toml` `check` (10-run median) | `11.13 ms` (min `8.32 ms`) | `9.96 ms` (min `8.81 ms`, paired) | `8.09 ms` (min `7.65 ms`) |

## Verification Commands and Results

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test d02_everyday_syntax --test d01_collections --test integer_contract --test r11_number_display --test value_ergonomics
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-syntax -p slime-hir -p slime-pkg
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-check --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test cli_e2e --test format_borrows --test main_result_return --test ticket03_no_silent_programs --test ticket15_everyday_ops --test r06_http_imports --test ticket14_std_builtin_impls
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `slime-lower`: `d02_everyday_syntax` 14/14 (includes VM W64/W32, Cranelift JIT, LLVM native, and freestanding Wasm32 parity + `Vec<u8>`/`Vec<u16>` packed literal coercion), `d01_collections` 23/23, `integer_contract` 3/3, `r11_number_display` 8/8, `value_ergonomics` 4/4.
- `slime-syntax`: `form_layout` 3/3 and full crate tests passed.
- `slime-hir`: unit tests, `h12_review_form_semantics` 2/2, `incremental` 6/6, `std_pruning` 7/7, `std_prune_review_adversarial` 5/5.
- `slime-pkg`: full crate tests passed (incl. `modules` 19/19, `l01_contracts` 11/11, `l01_review` 8/8).
- `slime-check`: all functional tests passed; pre-existing failures only on `h08_module_layout` and `h08_review_split_guard` because `crates/slime-check/src/output.rs` was already 1,585 lines at `b25e7cb8` (`L01`; D02 added 2 lines for `Defer`/`ErrDefer` arms -> 1,587 lines).
- `slime-db`: unit tests 10/10, `apps_check` 1/1; 5 pre-existing `db_suite` failures (`mir_reused_functions == 0`) traced to `L01`'s `Function::carried_transfer` span comparison and routed to `B02` (#128/#129/#139).
- `slime-cli`: `cli_e2e` 18/18, `format_borrows` 1/1, `main_result_return` 2/2, `ticket03_no_silent_programs` 21/21, `ticket15_everyday_ops` 3/3 (142 everyday ops), `r06_http_imports` 16/16, `ticket14_std_builtin_impls` 2/2 (verified on merged `7f8a2ef9`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings.
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: passed (`Nothing was dropped or reworded since origin/v0.1.0/integration`).

## Round 2 Review Fixes (responding to `#194`)

Merged `origin/v0.1.0/integration` (`438dbda7`, includes `T08`) and fixed the verified findings from independent review (`#194`), covered by `d02_round2_review_regressions` in `crates/slime-lower/tests/d02_everyday_syntax.rs`:

1. **Private `fn main()` dropped with inline `mod` `pub fn`:** `flatten_inline_modules` now sets `cloned.vis = Visibility::Private` on flattened non-root items (`Fn`, `Struct`, `Enum`, `Trait`, `TypeAlias`, `Const`) after recording `ModNode.exports`, so `__mod.a.get` never enters `module.entry_points` and never shakes out private `fn main()` from native IR.
2. **Commented formatting with quoted interpolation (`crates/slime-syntax/src/format/mod.rs`):** `restore_comments` now lexes formatted output with `lex_with_edition(..., edition)` instead of hardcoded `Edition::V04`.
3. **Nested block `errdefer` on error tail (`crates/slime-lower/src/core/bodies.rs`, `patterns/control.rs`):** `emit_exit_cleanups_for_value` now inspects the materialized value's `Type` instead of `bc.func.ret_ty`, and `lower_block_with_root` invokes it on nested blocks whose tail has checked type `Ty::Result(..)` or `Ty::Option(_)` when `errdefer` is present.
4. **`errdefer` inside non-`Result`/`Option` closure in `test` (`crates/slime-check/src/closures/mod.rs`):** `check_closure` now saves and clears `self.in_test` alongside `self.defer_scopes`.
5. **Inline `mod` `pub use` re-exports (`crates/slime-hir/src/forms/everyday/mod.rs`):** tracks `is_pub` on imports, inserts resolved `pub use` items into `node.exports`, and iterates export propagation + import resolution to a fixpoint so re-export chains resolve cleanly.
6. **Format-string placeholder span drift (`crates/slime-syntax/src/forms/expression/format_string.rs`):** computes `delta` from raw `raw_inner` offsets (`open_pos + 1`..`close_pos`) instead of unescaped `value` byte offsets, keeping spans exact after escapes and multibyte UTF-8.
7. **`defer` + `return`/`break` loop writeback ordering (`crates/slime-lower/src/patterns/control.rs`):** runs `emit_loop_writeback` before `emit_cleanup_exprs` on `break` and before `emit_exit_cleanups_for_value` on `return` (and before evaluating `Path`/`Index`/`Field` return values so `return xs` / `return xs[0]` observes mutated elements and flushes before moving owned `xs`).
8. **Bonus items:** raw strings `r#*"..."#*` inside `{}` (`lexer.rs`, `format_string.rs`, `split_format_expr_and_spec`) and assignment statements in `defer`/`errdefer` (`defer x = 3`, `errdefer n += 2`, wrapped in a single-statement `ExprKind::Block`).
9. **Design note on `#194` item 2 (`"brace={if true {"{" + "}"} else {"x"}}"`):** In Edition 0.5, every `"..."` literal supports `{expr}` interpolation (unless doubled `{{`/`}}`). The byte sequence `"{" + "}"` is lexically identical to an interpolated string containing the string literal `" + "` — the exact same behavior as Python 3.12+/3.15 PEP 701 (`f"{" + "}" == ' + '`). Disabling interpolation inside nested quotes would break `"outer={"inner {pick("x", "y", true)}"}"` and give `"..."` two meanings. Escape literal braces inside interpolated strings as `"{{"` and `"}}"` (or use raw strings `r"{"`).

## Remaining Gaps and Follow-Ups

1. **Human / external acceptance checks (A04 / A23):** The 16 original everyday tasks (`original_16`) are absent from the repo and the 20-developer human study in `A23` is external; the 100-task suite above uses fresh cold-start LLM agents, not human developers.
2. **Thread-local `CLEANUP_SCOPES` in `crates/slime-lower/src/patterns/control.rs`:** Keyed by `(FuncId, function name)` to avoid editing `crates/slime-lower/src/mir_lower.rs` while `L04` held it. Follow-up: lift into a `cleanup_scopes` field on `BodyCtx` after `L04` merges.
3. **Number ambiguity diagnostics:** Unconstrained integer/float literals keep existing `i32`/`f32` defaults so no existing program changes meaning; conflicting constraints (`i64` vs `u8`, int vs float, negative into unsigned, unconstrained `5000000000`) error cleanly.
4. **`linear.rs` early `return` with `defer`:** `linear.rs` evaluates `defer` bodies at block exit on reachable paths (and `errdefer` on a cloned flow); running `defer` bodies on early `return` inside `linear.rs` is left as a follow-up.
5. **Pre-existing `origin/v0.1.0/integration` failures outside D02's scope:** `slime-check` `h08_module_layout` / `h08_review_split_guard` (`src/output.rs` 1,585 lines from `L01`), and `slime-db --test db_suite` 5 tests (`Function::carried_transfer` relocation/comparison from `L01`, being fixed in `B02`).
6. **Linux / Windows CI:** Verified locally on macOS arm64 (native + W32 + freestanding Wasm32); Linux x86-64 and Windows runs happen in CI / reviewer pass.
7. **Task `099` prompt:** Uses `'a' as u8`, which is not Slime syntax; kept unedited for strict first-try honesty.
