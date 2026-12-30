# Z01 · Turn Rust code into Slime code — Evidence

- **Agent:** `z01-builder`
- **Branch:** `v0.1.0/work/Z01-turn-rust-code-into-slime-code`
- **Base commit (`origin/v0.1.0/integration`):** `cddde5998285036aa9d90880838623171639439f` (merged `4d2f916513926c98cecec934071f3fae9361b367` [`G11`], `6fea81c63b8c044828762a5e57dcf8ab76deed3c` [`M01`], `62066f43` [`P07`/`F02`/`V05`/`V03`/`S05`], and `d544ba63` [`S04`/`C01-E`] before Round 3 submit)
- **Round 1 implementation commit:** `8bc53aa9a52532bd31526d02b39e5b043b31789b` (PR #119)
- **Round 2 implementation commit:** `67163fb37d8636fcbce3b1f2ac4dacf5e3873714` (impl `b06b1694`)
- **Round 3 fixes (`#814` blind review):** fixed all 6 defects (`pending_obligations` leaking from `const`/`static`/`ImplItem::Const` across items, `pending_obligations` draining inside nested `if`/`while`/`for`/`match`/`closure`/`block`/`diverge` blocks, `Expr::Closure` param type binding & shadowing, `Expr::Match` arm + `if let`/`while let` pattern shadowing, `bool as T` using `.to_u32()` for `u32` and `if b { 1T } else { 0T }` for other integer targets instead of nonexistent `.to_i32()`, and `#[cfg(...)]` flagged uniformly across `mod`/`const`/`static`/`type`/`trait`/`impl` with `a.meta.to_token_stream()` so `#[cfg(test)]` is cleanly skipped and no `#[# [...]]` appears), plus minor `verify.rs` note counting error-severity diagnostics in `count_json_diagnostics`.
- **Owned crate & scope:** `crates/slime-migrate/` (standalone library + CLI `slime-migrate`), `Cargo.toml` (+1 workspace member line), `Cargo.lock` (+9 lines referencing already-locked `proc-macro2`, `quote`, `syn 2.0.119`), `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_summary.json,open100_summary.json}`. Zero edits to any compiler crate, runtime, stdlib, `slime-cli`, or `tools/ci_perf_baseline.json` (0.000% compiler/app binary impact).
- **Scorecard rows:** `A01`, `A21`, `A42`.
- **No `SLIME_PERF_OVERRIDE` used.** Zero new third-party dependencies added.

## Hosts and Toolchains

- **macOS ARM64 (`arm64-apple-darwin`):** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew `clang 23.1.8`, `Python 3.15.3`, `Node v26.15.1`.
- **Linux x86-64 (Round 3 `bx_hrbev69z`, deleted; Round 2 `bx_7c976vkr`, deleted; Round 1 `bx_x5b5dwet`, deleted):** `boat.dev --from slime-v010-base --type large`, kernel `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, Ubuntu `clang 23.1.8`, `Python 3.12.3`, `Node v24.22.1`.

## Deliverable (`crates/slime-migrate/`)

| File | Responsibility |
| --- | --- |
| `src/lib.rs` | `MigrateOptions`, `TranslatedModule`, `CrateReport`, `translate_source`, `translate_crate` (two-pass exported `#[macro_export]` collection + per-file local macros, `mod.slime`-preserving filename escaping, valid `[lib]`/`[[bin]]` `slime.toml`, `trusted = true` iff obligations exist, real parent `[workspace.package]` inheritance defaulting to `"unknown"`, `clean_prod_pct() == 0.0` when `parse_errors > 0 && prod_fns_total == 0`) |
| `src/comments.rs` | UTF-8 comment scanner preserving `//!`, `///`, `//`, `/* */` and trailing line comments (raw/byte/c strings, escapes, char/lifetime quotes) aligned via `proc_macro2` `span-locations`, tracking explicit `emitted_count` and per-comment `consumed` flags so skipped comments are never counted and emitted `#[doc]` attrs are never duplicated inside bodies or at EOF |
| `src/keywords.rs` | Escaping for all 36 reserved keywords from `slime-syntax/src/token.rs` and `MigrateDiag` codes |
| `src/types.rs` | Rust `syn::Type`/`Path`/`Generics`/`where` mapping (`Vec`, `Option`, `Result`, `Box`, `Map`, `Set`, `String`, `str`, `[T]`, `[T; N]`, `Ptr`/`MutPtr`, `dyn`, bare `Some`/`None`/`Ok`/`Err`, `strip_generic_args`, `translate_type_path`) |
| `src/lifetimes.rs` | Named-lifetime and elision rules -> Slime `from a, b` return clauses (walking `Tuple`/`TupleStruct`/`Struct`/`Slice` parameter patterns via `ParamBorrowInfo`, flagging destructured complex lifetimes), `view struct` detection, parameter modes |
| `src/macros.rs` | `MacroTable` splitting `exported` (`#[macro_export]`) vs file-local macros (`for_file`), nested-repetition `macro_rules!` expander (including statement-position `Stmt::Macro` via `visit_block_mut`), `render_slime_format_string` preserving valid Slime specs (`:08x`, etc.) and flagging `M_FORMAT_SPEC` / `M_FORMAT_DUP_ARG`, plus std macro lowerings |
| `src/safety.rs` | `unsafe` block / `unsafe fn` / `unsafe impl` / `unsafe trait` / `static mut` / `extern "C"` (`Fn`, `Static`, `Type`) analyzer catching `ptr::{read,write,copy,copy_nonoverlapping,replace,swap,drop_in_place,*_volatile,*_unaligned,write_bytes}` and pointer methods without substring gates, emitting L13-compatible `@slime-obligation(..., witness="")` comments |
| `src/emit.rs`, `src/emit_expr.rs`, `src/emit_item.rs` | Scoped `local_types` inference (params, `let`, `for` range element types, unified int binary ops) for bitwise `~` vs logical `!` (`M_AMBIGUOUS_NOT`), widening-safe `as` checks (`M_LOSSY_CAST`), `.to_owned()` restricted to known `str`/`String` (`M_TO_OWNED`), `.cloned()`/`.copied()` flagged (`M_CLONED_COPIED`), `eprint!` preserved and flagged (`M_EPRINT`), call-site `mut` preserved for `&mut`, `unsafe` block scope preserved and expression `unsafe` obligations hoisted above enclosing statement, labeled blocks preserved and flagged (`M_LABELED_BLOCK`), ASCII control chars `< 0x20 || 0x7f` escaped as `\xHH`, `#[cfg(...)]` flagged (`M_CFG_ATTR`), `Result`-returning tests flagged (`M_TEST_RESULT`), `unsafe`/`async`/`#[cfg]` checked before `is_test`, `view enum` flagged (`M_VIEW_ENUM`), generic `Default` impls preserve `<T>`, exact token matching in `fields_block_slime_derive` (`Archive`/`Toolbox`/`Sandbox` no longer false-positived), `first_token_line` pre-flush + enum struct-variant field docs |
| `src/verify.rs` | `check_with_slime` and `compare_executables` (checking `exit`, `stdout`, and `stderr` on every iteration + median runtime comparison) |
| `src/json.rs`, `src/main.rs` | Zero-dependency JSON writer and `slime-migrate {file,crate,batch,verify}` CLI |

## Round 2 Fixes (`#753` Blind Review + Self-Testing)

1. **Call-site `&mut` & `unsafe` scope/hoisting:** `render_call_args` preserves `mut ` on `&mut` arguments; `Stmt::Expr(Expr::Unsafe)` keeps `{ ... }` scope; `Expr::Unsafe` saves/restores `pending_obligations` so `@slime-obligation` comments hoist above the enclosing statement instead of printing mid-expression.
2. **Sound casts & bitwise vs logical `!`:** added scoped `local_types` (including `for i in 1..=limit` range element inference and `unify_int_type` for int literals); `as` checks `is_widening_cast_safe` and flags `M_LOSSY_CAST` on narrowing/float/unknown casts; `!` distinguishes `bool` vs `int` and flags `M_AMBIGUOUS_NOT` when unknown.
3. **Silent semantic changes fixed or flagged:** `eprint!` emits `eprint(...)` + `M_EPRINT` (never `eprintln`); `.to_owned()` converts only on known `str`/`String` (else `M_TO_OWNED`); `.cloned()`/`.copied()` flag `M_CLONED_COPIED`; labeled blocks keep `'label: { ... }` + `M_LABELED_BLOCK`; control chars `< 0x20 || 0x7f` escape as `\xHH`; valid Slime format specs (`:08x`, etc.) are preserved while unsupported specs flag `M_FORMAT_SPEC` and repeated non-trivial args flag `M_FORMAT_DUP_ARG`; `Result`-returning tests flag `M_TEST_RESULT`; non-test `#[cfg(...)]` flags `M_CFG_ATTR`; `pick_tuple` destructured lifetimes keep `from a`; `Borrowed<'a>` enums flag `M_VIEW_ENUM`; generic `Default` impls preserve `<T>`; `fields_block_slime_derive` uses exact token matching (`Archive`/`Toolbox`/`Sandbox` keep `@derive(Clone, PartialEq)`).
4. **Trust boundary coverage:** `emit_fn` checks `unsafety`, `asyncness`, and `#[cfg(...)]` before `if is_test`; `obligations_for_foreign_mod` emits obligations for `ForeignItem::Static` (`M_EXTERN_STATIC`) and `ForeignItem::Type` (`M_EXTERN_ITEM`); `UnsafeVisitor` catches `ptr::{read,write,copy,copy_nonoverlapping,...}` and drops substring pointer-name gating.
5. **Macro scoping & statement-position expansion:** `MacroTable` separates `#[macro_export]` macros from file-local macros (`for_file(&file)`) preventing cross-file collisions; `visit_block_mut` expands statement-position `Stmt::Macro`.
6. **Honest comments, metadata, `clean_prod_pct()`, and `stderr` parity:** `CommentCursor` counts only genuinely written comments (`emitted_count` + `consumed` flags), preserves orphan/inner doc comments and `//!` after copyright headers, uses `first_token_line` before emitting `struct`/`enum`/`impl` docs, and emits enum struct-variant field docs (fixing both `///` duplication inside bodies and `token.rs`'s `15/140` undercount back to `140/140`); `parse_cargo_metadata` walks parent dirs for `[workspace.package]` and falls back to `"unknown"` (zero fabricated defaults); `clean_prod_pct()` returns `0.0` when `parse_errors > 0 && prod_fns_total == 0`; `compare_executables` checks `exit`, `stdout`, and `stderr` on every iteration.

## Failing and Passing Controls & Regression Suite

**20/20** tests pass on macOS ARM64 (`cargo test --locked --offline -p slime-migrate`):
- `z01_translate_unit` (**10/10**): comments + names, lifetimes -> `from` & `view struct`, nested `macro_rules!`, derives, `unsafe` + `extern "C"` obligations, std macros/casts/keywords/`Option::Some`/`Result::Ok`, regressions (`Self`, `QSelf`, closure assign, item macros, `as _`, by-value `mut`, trailing floats, chained tuples, tuple-struct `..`, anon `const _`), plus failing controls (`failing_control_rejects_broken_rust_syntax`, `failing_control_flags_inline_asm_and_unexpanded_macros`).
- `z01_differential_parity` (**3/3**): `passing_control_math_crate_translates_unedited_and_passes_slime_tests_and_parity` (`0` edits, `0` diagnostics, `2/2` Slime tests, byte-exact `rustc -O` vs `slime build --release`), `trusted_package_emits_slime_verify_compatible_obligations`, and `module_filename_escaping_keeps_mod_slime_and_escapes_keyword_modules`.
- `z01_round2_regressions` (**7/7**): `mut_ref_call_site_preserves_mut_and_unsafe_preserves_block_scope`, `casts_and_bitwise_vs_logical_not_are_sound` (incl. `range_widen_ok` `for i in 1..=limit`), `silent_semantic_changes_are_fixed_or_flagged`, `trust_boundary_covers_unsafe_tests_extern_statics_and_ptr_ops`, `stmt_macros_expand_and_private_macros_stay_module_scoped`, `comments_metadata_parse_error_pct_and_stderr_parity_are_honest` (incl. outer `///` once + inner orphan `///` once, `4/4`), and `round3_obligations_shadowing_bool_casts_and_cfg_mod_are_sound` (all 6 `#814` Round 2 review defects + `#[cfg(test)]` non-flagging).

## Apples-to-Apples Comparison vs E09 (`crates/slime-syntax`)

| Metric | E09 baseline (`translate.py`) | Z01 Round 2 (`slime-migrate`) |
| --- | --- | --- |
| Files parsed by `slime-migrate` | 9 source files | **51 / 51** files (**0** parse errors) |
| Single-file Slime `E01xx` parse errors | `166` across 9 files (`relocate.rs` unparseable) | **0** across all 39 `src/**/*.slime` files (`relocate.slime` parses cleanly) |
| Declarative `macro_rules!` (`fields!`, `variants!`) | 0 / 55 generated impls emitted | **2 / 2** macro invocations expanded into plain `impl Relocate` code |
| Comments preserved (no duplicates) | not tracked | **951 / 951 (100.00%)**, **0** duplicate doc lines |
| Translator M-clean prod functions (0 `M_*` flags) | 28 / 305 (9.18%) in checking subset | **234 / 319 (73.35%)** (honest Round 2 flags; down from 301/319 in Round 1) |
| Whole-package `slime check` diagnostics | partial hand-repaired subset only | **3 `resolve/name` diagnostics** (`2x E0202` missing `slime_diagnostics`, `1x E0212` `crate -> format -> crate` cycle) — **note:** `resolve/name` errors stop checking **before** full body typechecking, so 3 diagnostics does not mean only 3 issues exist in the crate |

## Corpus Results (`SLIME-26` and `OPEN-100`, macOS ARM64, Round 2)

Full per-crate records (zero local paths): [`slime26_summary.json`](slime26_summary.json) and [`open100_summary.json`](open100_summary.json). Single-file `E01xx` sweep parses `slime check --json`'s JSON array output directly across every emitted `.slime` file (including tests).

| Corpus | Crates | `.rs` files | Rust LOC | Slime LOC | Parse err (`syn`) | Single-file Slime `ZERO E01xx` | M-clean prod fns (0 `M_*` flags) | M-clean test fns | `macro_rules!` expanded | Comments kept (honest) | Trusted crates / obligations | Whole-pkg `slime check` OK |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Slime compiler (`SLIME-26`)** | 26 | 1,298 | 634,880 | 407,578 | **0** | **1,218 / 1,298 (93.84%)** (`767` `E01xx`) | 5,432 / 9,665 (**56.20%**) | 3,015 / 4,917 | 40 | **22,420 / 22,453 (99.85%)** | 2 / 116 | **0 / 26** |
| **100 permissive open crates (`OPEN-100`)** | 100 | 1,253 | 371,794 | 363,824 | **0** | **1,081 / 1,253 (86.27%)** (`4,296` `E01xx`) | 10,372 / 17,553 (**59.09%**) | 3,909 / 7,376 | **8,434** | **84,930 / 87,139 (97.46%)** | 66 / 4,067 | **0 / 100** |

Top `M_*` diagnostic drivers in Round 2 (why M-clean dropped honestly vs Round 1's 77.12% / 67.33%, while `macro_rules!` expansion nearly doubled on `OPEN-100` from `4,383` -> `8,434` and single-file parse-clean edged up from `86.03%` -> `86.27%`):
- `SLIME-26`: `M_DEREF` (6,114), `M_LOSSY_CAST` (5,671), `M_AMBIGUOUS_NOT` (3,736), `M_FORMAT_SPEC` (1,524), `M_CLONED_COPIED` (985), `M_MACRO_UNEXPANDED` (959), `M_TO_OWNED` (782), `M_STRUCT_UPDATE` (611), `M_RAW_PTR` (483), `M_IMPL_TRAIT` (463), `M_DERIVE_UNSUPPORTED` (355), `M_SHARED_PTR` (211), `M_CFG_MACRO` (145), `M_DYN_TRAIT` (143), `M_CFG_ATTR` (129).
- `OPEN-100`: `M_DEREF` (6,930), `M_MACRO_UNEXPANDED` (5,213), `M_LOSSY_CAST` (5,052), `M_UNSAFE` (3,264), `M_QUALIFIED_PATH` (1,867), `M_RAW_PTR` (1,449), `M_AMBIGUOUS_NOT` (1,072), `M_CFG_ATTR` (1,048), `M_CAST` (860), `M_SHOULD_PANIC` (807), `M_UNINIT_LET` (580), `M_IMPL_TRAIT` (561), `M_FORMAT_SPEC` (499), `M_ASYNC` (343), `M_DYN_TRAIT` (306).

Note: `OPEN-100` crates were selected from the local offline Cargo registry cache filtering strictly on permissive `Cargo.toml` licenses (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `CC0-1.0`, `Unlicense`, `0BSD`, `BSL-1.0`, `Unicode-3.0`, `LLVM-exception`).

Whole-package `slime check` blockers (beyond `E01xx`): cyclic parent/child module imports (`E0212`), cross-crate Rust dependencies (`E0202`), missing Rust std/core traits (`Display`, `Error`, `IntoIterator`, `AddAssign`, `RemAssign`, `MulAssign`, `From`, `BitAnd`, `BitOr`, `Default` -> `E0211`), and recursive/Box/Map/Set derives (`E0208`).

## Differential Output Parity & Speed (`rustc -O` vs `slime build --release`, 7-run median, Round 1)

| Kernel | Platform | Outputs match | `rustc -O` (ms) | Slime release (ms) | Delta | `<= 5%` |
| --- | --- | :---: | ---: | ---: | ---: | :---: |
| `wrap_mix` | macOS ARM64 | YES | 21.550 | 21.617 | **+0.31%** | YES |
| `fib_iter` | macOS ARM64 | YES | 2.224 | 1.873 | **-15.80%** | YES |
| `collatz` | macOS ARM64 | YES | 13.462 | 17.945 | +33.31% | NO |
| `wrap_mix` | Linux x86-64 (`bx_x5b5dwet`) | YES | 5.744 | 6.343 | +10.42% | NO |
| `fib_iter` | Linux x86-64 (`bx_x5b5dwet`) | YES | 1.135 | 1.110 | **-2.22%** | YES |
| `collatz` | Linux x86-64 (`bx_x5b5dwet`) | YES | 11.239 | 19.746 | +75.70% | NO |

(Note: `collatz` executes checked signed integer arithmetic in Slime vs unchecked wrap/UB assumptions in `rustc -O`, accounting for the `+33%` / `+76%` gap on `n * 3 + 1`.)

## Verification Commands & Results

```sh
cargo test --locked --offline -p slime-migrate
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- **macOS ARM64 (Round 3):** `slime-migrate` **20/20** (`z01_translate_unit` **10/10**, `z01_differential_parity` **3/3**, `z01_round2_regressions` **7/7**); live `slime run` verified `bool_casts` (`b.to_u32()`, `if b { 1i32 } else { 0i32 }`, `if b { 1u8 } else { 0u8 }`) exits `0`; `slime-syntax` (**53** files, **0** parse errors) -> **241/329 (73.25%)**, **984/984 (100.00%)** comments; `cargo clippy --locked --workspace --all-targets -- -D warnings` **0 warnings**; `check_docs_codeblocks.sh` **95/95**; `swarm.py verify --against origin/v0.1.0/integration` clean; `git diff --check` clean.
- **Linux x86-64 (Round 3 `bx_hrbev69z` at `5d1c71ce`, deleted):** `cargo build --locked -p slime-cli -p slime-migrate` OK; `cargo test --locked -p slime-migrate` **20/20** (`z01_translate_unit` **10/10**, `z01_differential_parity` **3/3**, `z01_round2_regressions` **7/7**); `cargo clippy --locked -p slime-migrate --all-targets -- -D warnings` **0 warnings**; live `slime run` verified `bool_casts` exits `0`; `slime-syntax` (**53** files, **0** parse errors) -> **241/329 honest M-clean (73.25%)**, **42/73** M-clean tests, **2/2** macros expanded, **984/984 (100.00%)** comments, **3 `resolve/name` diagnostics** (`2x E0202`, `1x E0212`, stopping before body typechecking).
- **Compiler/app size & perf impact:** `slime-migrate` is a standalone workspace crate with zero edges from `slime-cli` or any compiler/runtime crate; `slime` binary size and guarded app binaries/caches are unaffected (`0.000%` delta by construction).

## Honest Missed Targets / Open Gaps (for owner decision via `--missed`)

Consistent with `E09`'s fallback finding and `AGENTS.md`'s no-nerfs rule, Z01 keeps its original target bar intact and records these misses honestly:
1. **Whole-crate unedited `slime check` & tests pass rate:** **0 / 26** Slime compiler crates and **0 / 100** open crates pass full whole-package `slime check` (and therefore not all translated crate tests run/pass) without manual glue or missing Slime language/stdlib features (`E0212`, `E0202`, `E0211`, `E0208`, proc-macros, `async`/`await`, `unsafe` raw pointers, `should_panic`).
2. **90% unedited function target:** honest Round 2 translator-flag clean (0 `M_*` diagnostics) is **56.20%** on `SLIME-26` (`5,432 / 9,665`, single-file parse-clean `93.84%`) and **59.09%** on `OPEN-100` (`10,372 / 17,553`, single-file parse-clean `86.27%`). Single-file `slime-syntax` itself reaches `39/39` zero `E01xx` parse errors, `951/951` comments with `0` duplicates, and `234/319` (`73.35%`) M-clean; full whole-package semantic typechecking remains below 90%.
3. **Speed within 5%:** met on `fib_iter` (macOS `-15.80%`, Linux `-2.22%`) and macOS `wrap_mix` (`+0.31%`), missed on Linux `wrap_mix` (`+10.42%`) and checked-arithmetic `collatz` (macOS `+33.31%`, Linux `+75.70%`).
4. **Windows / Linux ARM64:** not yet run on those hosts.
5. **Recommended path (unchanged from E09 + P05):** keep using `P05` safe borrowed FFI wrappers for existing Rust crates while moving greenfield modules and clean leaf Rust modules via `slime-migrate`.
