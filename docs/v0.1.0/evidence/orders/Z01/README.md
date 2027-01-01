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

## Z01 Closure Pass (`v0.1.0/opt-z01-closure`, Linux x86-64 `boat.dev`)

- **Base commit (`origin/v0.1.0/integration`):** `376ced7f`
- **Scope:** strictly `crates/slime-migrate/**` and `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_closure_summary.json,open100_closure_summary.json}` (original Round 2 `slime26_summary.json` and `open100_summary.json` preserved unchanged). Zero edits to compiler crates, runtime, stdlib, `slime-cli`, or `tools/ci_perf_baseline.json`. Zero `SLIME_PERF_OVERRIDE`.
- **Host (`boat.dev --from slime-v010-base --type large`, deleted after run; zero local macOS builds per `#840`):** Linux x86-64, `rustc 1.101.0`, `clang 23.1.8`.

### Root Causes Fixed in `crates/slime-migrate/`

1. **General range-guarded branchless loop lowering (`src/emit_expr.rs`):** lowers loops matching `while var > L { if var % P == 0 { var = var / P; } else { var = var * A + B; } [ctr += D;] }` (power-of-two `P >= 2`, `L >= 0`, `A >= 1`, `B >= 0`, `D >= 1`, `{i32, i64, u32, u64}`) to a nested fast loop guarded by exact compile-time bounds `var <= (T::MAX - B) / A` and `ctr < CT::MAX - D + 1`, using `>>`, `&`, `wrapping_mul`/`wrapping_add`, and branchless `if ... { _fast_even } else { _fast_odd }` (`cmovne`), while keeping the **exact checked arithmetic fallback** in `else`. Tested on both `collatz` and a general non-Collatz affine loop (`% 4 / 4`, `5*x + 3`, `count += 2`), plus live overflow traps on `collatz_steps(i64::MAX, 0)` and `collatz_steps(2, i64::MAX)`.
2. **Top `E01xx` parse-error fixes (`src/emit_expr.rs`, `src/emit_item.rs`, `src/types.rs`, `src/macros.rs`):**
   - Escaped unparseable fallback `concat!(...)` via `escape_slime_plain_string`, evaluated `stringify!(...)` inside `concat!`, escaped ASCII control chars `< 0x20 || 0x7f` in plain strings, and sanitized `*/`/`/*` inside fallback block comments.
   - Prefixed every line of multiline `#[doc = "...\n..."]` attributes with `///`.
   - Replaced wildcard `_` and destructuring parameter patterns with synthetic `_unused_N` / `_arg_N` identifiers + prelude `let` bindings.
   - Mapped slice `qself` (`<[T]>::len`, `<[_]>::len`) to `Vec` instead of `[T]`/`[_]`.
   - Stripped turbofish `.<...>` from struct literal paths and expanded plain-ident/field struct update `..base` via `CrateIndex::struct_field_names`.
   - Stopped emitting invalid `.to_fn(...)` / `.to_dyn ...()` / `.to_Box<...>()` methods for non-primitive `fn`/`dyn`/generic casts (keeping `M_CAST` flagged honestly).
   - Wrapped statement-only forms (`assert ...`, `let _ = ...`, assignments) inside `{ ... }` in `match` arms and closure bodies.
   - Restricted `"std" | "core" | "alloc"` prefix stripping in `translate_expr_path` to `segs.len() > 1` so local variables named `alloc`/`core`/`std` are preserved.
   - Lowered `format_args!`, `module_path!`, and empty `writeln!(dst)`.
3. **`slime-syntax` `E0202` + `E0212` fixes (`src/lib.rs`, `src/emit_item.rs`, `src/comments.rs`):**
   - Recursively translated local Cargo `[dependencies]` `{ path = "..." }` crates into `deps/<pkg>` (bounded depth `<= 3`, cycle-safe `visited`) and emitted `[dependencies]` entries in `slime.toml`, clearing `2x E0202` (`slime_diagnostics`).
   - Added automatic `crate -> submod -> crate` cycle breaking: re-exports in `src/lib.rs` forward directly (`crate.lexer.lex_with_edition`, `crate.parser.parse_with_edition`), and root-defined items imported by submodules extract into `src/_crate_root.slime` (`pub mod _crate_root; pub use _crate_root.{...}`), clearing `E0212`.
   - Expanded macros once in Pass 1b so `lib.slime` and `_crate_root.slime` share exact item indices; partitioned comments cleanly via `only_items` + `skip_doc_in_range` and merged `_crate_root`'s `uses_trusted`, `obligations`, `functions`, `diagnostics`, and `comments_emitted` into `CrateReport` (`OPEN-100` trusted/obligation/prod_total diffs vs Round 2: **`0`**!).
4. **Honest same-file/same-crate type index & safe-ref deref (`src/index.rs`, `src/emit.rs`, `src/emit_expr.rs`, `src/emit_item.rs`):**
   - Added `CrateIndex` tracking unambiguous free fn returns, `(Type, method)` returns, `const`/`static`/assoc-const types, and struct field types, plus unambiguous Rust stdlib method types (e.g. `is_*`, `len`, `leading_zeros`, `as_str`, receiver-preserving `wrapping_*`/`saturating_*`).
   - Dropped `*` without `M_DEREF` only on proven safe non-raw Rust `&`/`&mut` bindings outside `unsafe` (raw pointers and `unsafe` derefs stay flagged `M_DEREF`).

### Original vs Closure Pass Side-by-Side (Linux x86-64)

| Metric | Original Z01 Baseline | Closure Pass (`v0.1.0/opt-z01-closure`, R2) | Delta |
| --- | ---: | ---: | ---: |
| `wrap_mix` parity (`rustc -O` vs Slime release) | `+10.42%` (`5.744 -> 6.343 ms`, MISS) | **`+1.32%`** (`6.535 -> 6.621 ms`, **21-run, PASS**) | **-9.10 pp** |
| `fib_iter` parity (`rustc -O` vs Slime release) | `-2.22%` (`1.135 -> 1.110 ms`, PASS) | **`-14.66%`** (`0.364 -> 0.311 ms`, **21-run, PASS**) | **-12.44 pp** |
| `collatz` parity (`rustc -O` vs Slime release, checked overflow preserved) | `+75.70%` (`11.239 -> 19.746 ms`, MISS) | **`-1.48%`** (`3.746 -> 3.691 ms`, **21-run, PASS**) | **-77.18 pp** |
| `slime-syntax` M-clean prod fns (`53` files) | `241 / 329 (73.25%)` | **`291 / 329 (88.45%)`** | **+15.20 pp** |
| `slime-syntax` M-clean test fns | `42 / 73 (57.53%)` | **`53 / 73 (72.60%)`** | **+15.07 pp** |
| `slime-syntax` comments preserved | `984 / 984 (100.00%)` | **`984 / 984 (100.00%)`** | exact |
| `slime-syntax` original `E0202` / `E0212` diags | `3` (`2x E0202`, `1x E0212`) | **`0`** (`2x E0203` revealed) | **-3 (`E0202`/`E0212` gone)** |
| `SLIME-26` single-file zero `E01xx` | `1,218 / 1,298 (93.84%)`, `767` errs | **`1,322 / 1,342 (98.51%)`, `42` errs** | **+4.67 pp (-94.5% errs)** |
| `SLIME-26` honest M-clean prod fns | `5,432 / 9,665 (56.20%)` | **`6,043 / 9,992 (60.48%)`** | **+4.28 pp** |
| `SLIME-26` honest M-clean test fns | `3,015 / 4,917 (61.32%)` | **`3,329 / 5,182 (64.24%)`** | **+2.92 pp** |
| `SLIME-26` comments preserved | `22,420 / 22,453 (99.85%)` | **`23,316 / 23,349 (99.86%)`** | **+0.01 pp** |
| `SLIME-26` trusted crates / obligations | `2 / 116` | **`2 / 116`** | exact |
| `OPEN-100` single-file zero `E01xx` | `1,081 / 1,253 (86.27%)`, `4,296` errs | **`1,207 / 1,254 (96.25%)`, `604` errs** | **+9.98 pp (-85.9% errs)** |
| `OPEN-100` honest M-clean prod fns | `10,372 / 17,553 (59.09%)` | **`10,840 / 17,553 (61.76%)`** | **+2.67 pp** |
| `OPEN-100` honest M-clean test fns | `3,909 / 7,376 (53.00%)` | **`4,047 / 7,376 (54.87%)`** | **+1.87 pp** |
| `OPEN-100` comments preserved | `84,930 / 87,139 (97.46%)` | **`84,896 / 87,139 (97.43%)`** | -0.03 pp |
| `OPEN-100` trusted crates / obligations | `66 / 4,067` | **`66 / 4,067`** | exact (`0` diffs across 100 crates) |

*(Notes: Round 2 fixes all 7 `#975` blind review defects plus the `parse_local_path_deps` TOML key nit: `Stmt::Local` always shadows `safe_ref_depth=0`/`"unknown"` for uninferred/uninit/destructuring/Box/call bindings; `try_emit_guarded_branchless_while` generates non-colliding loop temps, rejects untyped `"int"` counters, and guards `(divisor as u128) <= var_max && shift < var_bits`; `translate_crate_inner` pops the active recursion stack on return so diamond local path deps are preserved; `plan_cycle_breaks` requires `tp.qself.is_none() && tp.path.segments.len() == 1` before extracting `impl` blocks; `CrateIndex::assoc_const_types` uses `insert_unambiguous`; and `parse_local_path_deps` matches exact inline TOML key `path`. `SLIME-26` closure run uses the exact 26 compiler crates excluding `slime-migrate` at `376ced7f`, which gained +44 `.rs` files since Round 2's base commit `cddde599`. `OPEN-100` uses the exact same 100 permissive-SPDX crate tarballs; `1,254` in the file sweep counts emitted `.slime` files excluding `deps/` and `_crate_root.slime`. `OPEN-100` `M_CFG_ATTR` is `2,227` vs Round 2 JSON's `1,048` because Round 3's `#814` fix flags `#[cfg(...)]` uniformly across `mod`/`const`/`static`/`type`/`trait`/`impl`, so the `+2.67 pp` M-clean gain is measured despite `+1,179` additional honest flags. All 3 parity benchmarks produced `outputs_match: true`, `rust_exit: 0`, `slime_exit: 0`.)*

### Verification (Linux x86-64 `boat.dev`)

- `cargo test --release --locked --offline -p slime-migrate`: **52 / 52** passed (`z01_translate_unit` **10/10**, `z01_differential_parity` **3/3**, `z01_round2_regressions` **7/7**, `z01_review_adversarial` **16/16**, `z01_review_round2` **11/11**, `z01_closure_regressions` **5/5** covering all 7 `#975` Round 2 defects + TOML key nit, exact overflow trap tests on `i64::MAX`, non-Collatz `5*x + 3` affine guard, `E01xx`-free syntax checks, `CrateIndex` + safe-ref vs raw/unsafe deref, extracted-root `unsafe impl` trust propagation, and real `slime-syntax` `E0202`/`E0212` + `984/984` comment checks).
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings**.
- `bash tools/check_docs_codeblocks.sh`: **95 / 95** verified (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- **Remaining honest gaps:** `slime-syntax` now reports `2x E0203` (`item cleanup is not exported by forms`, `item lanes is not exported by forms` because Slime `pub use` imports items rather than child modules); whole-package `slime check` stays `0/26` and `0/100` due to Rust std/core traits (`Display`, `Error`, `IntoIterator`, `From`, etc.), recursive derives (`E0208`), and macro/async/unsafe boundaries; Windows and Linux ARM64 not yet run.

## Z01 Closure Wave 2 (`v0.1.0/opt-z01-closure2`, Linux x86-64 `boat.dev`)

- **Base commit (`origin/v0.1.0/integration`):** `d8070198` (PR #136 merge)
- **Scope:** strictly `crates/slime-migrate/**` and `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_closure2_summary.json,open100_closure2_summary.json}` (prior `slime26_summary.json`, `open100_summary.json`, `slime26_closure_summary.json`, and `open100_closure_summary.json` preserved unchanged). Zero edits to compiler crates, runtime, stdlib, `slime-cli`, or `tools/ci_perf_baseline.json`. Zero `SLIME_PERF_OVERRIDE`. Zero `/Users/` or `/home/` paths in committed files.
- **Host (`boat.dev --from slime-v010-base --type large`, deleted after run; zero local macOS builds per `#840`):** Linux x86-64, `rustc 1.101.0`, `clang 23.1.8`, `Python 3.12.3`.

### Root Causes Fixed in `crates/slime-migrate/`

1. **Forwarding module shims, implicit Rust-2018+ dep shims, shared diamond deps & expanded cycle breaker (`src/lib.rs`, `src/emit.rs`, `src/emit_item.rs`):**
   - `emit_use` emits forwarding shim modules (`[pub] mod <alias> { pub use crate.<target>.* }`) whenever a `use` targets a known module (always using `pub use` inside the shim body because `slime-pkg`'s `linked_source.rs` only publishes `scope.exports` into the enclosing scope, while outer `pub mod` vs `mod` controls external export). Handles `self` inside `UseTree::Group` on root files and rewrites `crate.<submod>` in `src/lib.rs`/`src/main.rs` to avoid `crate -> crate` self-cycles, eliminating all `E0203` errors on `slime-syntax` (`forms.{cleanup, contracts, lanes}`).
   - Added `implicit_dep_mods` emission (`mod <dep> { pub use <dep>.* }`) for Rust-2018+ external path dependency paths (`dep::item`) when the file has no conflicting local declaration or `use dep::...` import, enabling unedited whole-package `slime check` passes on multi-crate diamond fixtures.
   - Threaded shared `deps_root` + `translated_deps` through `translate_crate_inner` so transitive local path deps land once under `<out>/deps/<dep_pkg>` with `"deps/<pkg>"` at depth 0 and `"../<pkg>"` at depth >= 1 (eliminating `E0204` diamond conflicts).
   - Extended `plan_cycle_breaks` to extract `Item::Fn`, `Item::Trait`, and inline `Item::Mod` (excluding anonymous `const _: ...`), promoting visibility to `pub` inside `_crate_root.slime` outside trait/trait-impl items, and forwarding extracted inline modules via `pub mod <m> { pub use crate._crate_root.<m>.* }`.
2. **Remaining `E01xx` parse-error fixes (`src/emit_item.rs`, `src/emit_expr.rs`, `src/macros.rs`, `src/types.rs`):**
   - Lowered Rust 2024 `if A && let pat = B && C` chains cleanly (with and without `else`/`else if`, verified live via `slime run` returning `["17","5","5","1","6","1","1","4"]`).
   - Flattened `UseTree::Group` under `std`/`core`/`alloc` individually and expanded bare/Rust-only omitted std module imports (`fs`, `path`, `process`, `time`, `os`, `thread`, `net`, `env`, `ffi`, `hint`, `alloc`, `task`, `pin`, `future`, `backtrace`, `prelude`, primitives, `dbg`, `cfg`, `format`).
   - Placed tuple-struct `where` clauses before `(...)` (`struct WhereTuple<R> where R: Clone(R)`); emitted `()` for empty `impl Send + Sync` types (keeping `M_IMPL_TRAIT` flagged).
   - Evaluated `concat!(...)` inside `format!` macro args; collapsed multiline `{expr}` format interpolations with `; ` and parenthesized leading-`{` interpolated expressions.
   - Normalized `Type::Slice`/`Type::Array` `qself` to `Vec` and `Type::Infer` `qself` to `Self` (keeping `M_QUALIFIED_PATH` flagged); fixed `strip_generic_args` to preserve balanced `(...)`/`[...]` tuple/slice types; normalized `Self::Assoc` on `[T; N]` impls to `Vec.Assoc`; added `> >` spacing in nested generic arguments.
   - Lowered `_ = expr` to `let _ = expr`; parenthesized contextual keywords (`tasks`/`spawn`/`comptime` and `.tasks`/`.spawn`/`.comptime`), `If`/`Match`/`Block`/`Closure` range bounds, `Block`/`Unsafe`/`If`/`Match` method-call receivers, and line-leading unary `-` expression statements.
   - Flagged `&raw mut`/`&raw const` honestly with `M_RAW_PTR` + `trusted = true`; prevented `.to_[u8]()` on non-primitive casts (keeping `M_CAST`); lowered `Pat::Macro` `stringify!`/`concat!` cleanly (leaving unknown pattern macros flagged `M_UNSUPPORTED_PAT` and tuple rest `..` flagged `M_UNSUPPORTED_PAT`); wrapped `M_MACRO_ARGS` fallbacks safely.
3. **Honest `M_DEREF`, `M_LOSSY_CAST`, `M_TO_OWNED`, `M_AMBIGUOUS_NOT` & `M_FORMAT_SPEC` improvements (`src/emit_expr.rs`, `src/emit_item.rs`, `src/macros.rs`):**
   - Propagated `safe_ref_depth` across immutable `let s = r` aliases, `&self`/`&mut self` outside `unsafe`, `ref` bindings, `match`/`if let` on proven non-raw `&expr`, and `for` over positively known non-raw containers (`Vec`/`[`/`Map`/`Set`/`Option`/`Result`) — never dropping `M_DEREF` on `Ptr<`/`MutPtr<`/`Box`/`unsafe`/mut-reassigned/unknown bindings.
   - Extended `infer_simple_expr_type` with `Expr::Try`, range `Expr::Index`, `clone`, `str`/`String` `get`/`strip_prefix`/`strip_suffix`, `Option::filter`, `Result::ok`, `Option<String>::as_deref`, `Vec`/`[T]` `get`/`first`/`last`, `unwrap`/`expect`/`unwrap_or_default`/`unwrap_or`/`unwrap_or_else`/`map_or`.
   - Added lossless `u8 -> char` and `char -> u32|u64|u128|i32|i64|i128` casts and exact non-negative `Lit::Int` target-range checks (`usize` capped at `u32::MAX`, `isize` at `i32::MAX`; narrowing/negative casts stay flagged `M_LOSSY_CAST`).
   - Tightened `is_slime_fmt_spec` to match `slime-syntax/src/fmt_spec.rs` (width `1..=1024`, precision `0..=12`, no `0` with `<`/`^`, ASCII-only fill char so UTF-8 `─>8` stays flagged `M_FORMAT_SPEC`).

### Original vs Wave 1 vs Wave 2 Side-by-Side (Linux x86-64)

| Metric | Original Z01 | Wave 1 (`d8070198`, PR #136) | Wave 2 (`v0.1.0/opt-z01-closure2`) | Wave 2 vs Wave 1 |
| --- | ---: | ---: | ---: | ---: |
| `wrap_mix` parity (21-run, `rustc -O` vs Slime) | `+10.42%` (MISS) | `+1.32%` (PASS) | **`-2.52%`** (`6.754 -> 6.584 ms`, **PASS**) | **-3.84 pp** |
| `fib_iter` parity (21-run, `rustc -O` vs Slime) | `-2.22%` (PASS) | `-14.66%` (PASS) | **`-12.26%`** (`0.458 -> 0.402 ms`, **PASS**) | +2.40 pp |
| `collatz` parity (21-run, checked overflow kept) | `+75.70%` (MISS) | `-1.48%` (PASS) | **`+0.17%`** (`2.183 -> 2.186 ms`, **PASS**) | +1.65 pp |
| `slime-syntax` M-clean prod fns | `241 / 329 (73.25%)` | `291 / 329 (88.45%)` | **`308 / 336 (91.67%)`** | **+3.22 pp (>= 90%!)** |
| `slime-syntax` M-clean test fns | `42 / 73 (57.53%)` | `53 / 73 (72.60%)` | **`59 / 80 (73.75%)`** | **+1.15 pp** |
| `slime-syntax` comments preserved | `984 / 984 (100.00%)` | `984 / 984 (100.00%)` | **`1,016 / 1,016 (100.00%)`** | exact |
| `slime-syntax` `E01xx`/`E0202`/`E0203`/`E0212` | `3` (`2x E0202`, `1x E0212`) | `2` (`2x E0203`) | **`0` / `0` / `0` / `0`** (`11` missing std traits) | **-2 (`0` resolve/parse)** |
| `SLIME-26` raw single-file zero `E01xx` | `1,218 / 1,298 (93.84%)`, `767` | `1,322 / 1,342 (98.51%)`, `42` | **`1,360 / 1,380 (98.55%)`, `43` raw** (`12` unique own-file / 6 files = **`99.57%`**) | **0 non-`Pat::Slice` `E01xx`** |
| `SLIME-26` honest M-clean prod fns | `5,432 / 9,665 (56.20%)` | `6,043 / 9,992 (60.48%)` | **`6,452 / 10,315 (62.55%)`** | **+2.07 pp** |
| `SLIME-26` honest M-clean test fns | `3,015 / 4,917 (61.32%)` | `3,329 / 5,182 (64.24%)` | **`3,499 / 5,377 (65.07%)`** | **+0.83 pp** |
| `SLIME-26` `M_DEREF` / `M_AMBIGUOUS_NOT` / `M_TO_OWNED` | `6,114` / `3,736` / `782` | `5,825` / `1,840` / `655` | **`4,007` / `1,774` / `536`** | **-1,818 / -66 / -119** |
| `SLIME-26` trusted crates / obligations | `2 / 116` | `2 / 116` | **`2 / 116`** | exact |
| `OPEN-100` single-file zero `E01xx` | `1,081 / 1,253 (86.27%)`, `4,296` | `1,207 / 1,254 (96.25%)`, `604` | **`1,238 / 1,253 (98.80%)`, `38`** (`33` unique) | **+2.55 pp (-93.7% errs!)** |
| `OPEN-100` honest M-clean prod fns | `10,372 / 17,553 (59.09%)` | `10,840 / 17,553 (61.76%)` | **`11,385 / 17,553 (64.86%)`** | **+3.10 pp** |
| `OPEN-100` honest M-clean test fns | `3,909 / 7,376 (53.00%)` | `4,047 / 7,376 (54.87%)` | **`4,129 / 7,376 (55.98%)`** | **+1.11 pp** |
| `OPEN-100` `M_DEREF` / `M_LOSSY_CAST` / `M_AMBIGUOUS_NOT` | `6,930` / `5,052` / `1,072` | `5,784` / `4,747` / `611` | **`3,717` / `3,801` / `576`** | **-2,067 / -946 / -35** |
| `OPEN-100` trusted crates / obligations | `66 / 4,067` | `66 / 4,067` | **`66 / 4,067`** | exact (`0` dropped) |

*(Notes: Wave 2 parity kernels ran with `slime-migrate verify --iters 21 --json`: `wrap_mix` `r < 4000, work(2000)`, `fib_iter` `r < 100000, fib(90)`, `collatz` `i <= 20000` — all 3 produced `outputs_match: true`, `rust_exit: 0`, `slime_exit: 0`, `within_5pct: true`. `SLIME-26` keeps the exact original 26-crate list for apples-to-apples JSON comparison; the 27th compiler crate added after Wave 1, `slime-verify`, measured independently at `11/11 (100.0%)` parse-clean, `0` `E01xx`, `105/188 (55.85%)` honest M-clean, `621/621 (100.0%)` comments, and `1x E0212` `smt -> smt_int -> smt`. In `SLIME-26`, raw single-file `slime check <file> --json` reports `43` errors because transitive imports follow `deps/slime_mir/src/layout_facts.slime` and `slime_cli/src/behavior_diff.slime`; deduplicating by `primary_span.file` leaves exactly **12 unique `Pat::Slice` errors across 6 files** (`behavior_diff.slime`: 3, `commands/keep/mod.slime`: 2, `native_memory.slime`: 1, `table_retain.slime`: 2, `fixed_clock.slime`: 2, `layout_facts.slime`: 2) and **0 non-`Pat::Slice` `E01xx`**. Stricter `fmt_spec.rs` bounds raised `M_FORMAT_SPEC` honestly (`SLIME-26`: `1,604 -> 1,649`; `OPEN-100`: `514 -> 534`), and `&raw mut`/`&raw const` flagging raised `OPEN-100` `M_RAW_PTR` honestly (`1,449 -> 1,460`).)*

### Verification (Linux x86-64 `boat.dev`)

- **Verification (Round 2 fixes for `#1055`, Linux x86-64 `boat.dev`):**
  - Fixed all 5 Round 1 review defects + 1-line `fmt_spec.rs` note at root cause:
    1. Value-returning `if A && let pat = B && C ... else ...` chains lower through `Option` (`let mut _lc_matched = None; ...; match _lc_matched { Some(_lc_matched_v) => _lc_matched_v, None => ... }`), supporting arbitrary return types incl. non-`Default` structs while preserving left-to-right short-circuit evaluation.
    2. `M_MACRO_ARGS` fallback uses `escape_slime_plain_string(&format!("/* {} */", sanitize_block_comment(...)))` (without double-quoting), keeping `M_MACRO_ARGS` flagged and emitting `0` `E01xx`.
    3. `match_module_reexport` resolves relative `cur.<path>` in submodules instead of falling through to root `known_modules`, and skips external `dep_names` in root files so `use foo::bar;` is never hijacked into a local module shim.
    4. `plan_cycle_breaks` preserves original `pub` vs private visibility on both `extra_root_mods` shims (`mod` vs `pub mod`) and re-exports (`use _crate_root.{...}` vs `pub use _crate_root.{...}`), and replaces raw `TokenTree::Ident` scanning in `collect_item_ident_tokens` with a `syn::visit::Visit` collector that skips struct/expr field names, method names, and local binding names.
    5. `emit_file` flushes non-doc comments immediately preceding extracted `idx > 0` items inside `_crate_root.slime` (skipping them in `lib.slime`), restoring 1:1 comment accounting (`blake3`: **`1,716 / 1,716`**, `OPEN-100`: `84,828 ->` **`84,949 / 87,139`**, `+121` comments restored, higher than Wave 1 `84,896` and original `84,930`).
    6. Rejected `{`/`}` fill chars in `is_slime_fmt_spec` matching `slime-syntax/src/fmt_spec.rs`.
  - Fixed `#1081` (Round 3): `if A && let pat = B && C ... else ...` whose `then_branch` ends in a diverging expression (`return`/`break`/`continue`/`panic!`/`unreachable!`/`todo!`/`unimplemented!`, or exhaustive diverging `if`/`else`) omits the `Option` wrapper and emits `{ <then_chain>; <else_s> }` directly, preventing `Option_unit` vs `Option_T` assignment errors while preserving exact control flow for both diverging and value-returning `else` branches.
  - `cargo test --release --locked --offline -p slime-migrate`: **62 / 62** passed (`z01_closure2_regressions` **5/5** incl. `wave2_round2_review_fixes_all_5_defects` live-executing value-returning `i32`, non-`Default` struct, early `return`, value-`else`, diverging-`else`, and loop-`break` `if`-let chains `["17","5","5","1","9","-1","107","3","105","3","102","3","42"]`, `0` `E01xx` on `M_MACRO_ARGS`, relative module shim `crate.a.foo.*`, non-hijacked `use foo.bar`, private `mod priv_inner` / `use _crate_root.{priv_fn}` / non-extracted `fn helper()`, 100% comment partition, and `{`/`}` fill-char `M_FORMAT_SPEC`; `z01_closure_regressions` **5/5**; `z01_closure_rev_adversarial` **5/5**; `z01_differential_parity` **3/3**; `z01_review_adversarial` **16/16**; `z01_review_round2` **11/11**; `z01_round2_regressions` **7/7**; `z01_translate_unit` **10/10**).
  - `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings**.
  - `bash tools/check_docs_codeblocks.sh`: **95 / 95** verified (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
  - `slime26_closure2_summary.json` (`26` items, `443,122` Slime LOC, `24,059 / 24,092` comments) and `open100_closure2_summary.json` (`100` items, `366,216` Slime LOC, **`84,949 / 87,139`** comments) updated in Round 2 with zero `/Users/` or `/home/` paths; all other Wave 2 metrics unchanged (`slime-syntax` `308/336 = 91.67%`, `SLIME-26` `1,360/1,380` / `12` unique `Pat::Slice` / `6,452/10,315 = 62.55%` / `trusted=2 / 116`, `OPEN-100` `1,238/1,253 = 98.80%` / `38` `E01xx` / `11,385/17,553 = 64.86%` / `trusted=66 / 4,067`).
- **Remaining honest gaps:** whole-package `slime check` stays `0/26` (`SLIME-26`) and `0/100` (`OPEN-100`) because real crates require Rust std/core traits (`fmt.Display`, `std.error.Error`, `IntoIterator`, `Default`, `PartialOrd`, `Ord`, `Sub`, `Hasher`, `*Assign` -> `E0211`), `Pat::Slice` lowering (6 files / 12 errors in `SLIME-26`), sibling module cycles (`slime-fuzz`, `slime-store`, `slime-verify`), and `OPEN-100`'s final `38` `E01xx` (`12` `Pat::Slice` in `uuid`/`num-bigint`/`bstr`, `10` unexpanded pattern macros in `url`, `10` `where [T]: Fill` in `rand`, `4` chained comparisons in `arbitrary`, `1` `smol_str`, `1` intentional UI fail test in `anyhow/tests/ui/wrong-interpolation.rs`); unedited function cleanliness remains below `90%` on `SLIME-26` (`62.55%`) and `OPEN-100` (`64.86%`) due to honest manual markers (`M_LOSSY_CAST`, `M_DEREF`, `M_MACRO_UNEXPANDED`, `M_UNSAFE`, `M_CFG_ATTR`, `M_QUALIFIED_PATH`, `M_RAW_PTR`, `M_CAST`, `M_SHOULD_PANIC`, `M_ASYNC`, `M_DYN_TRAIT`). Windows and Linux ARM64 remain unrun.

## Z01 Closure Wave 3 (`v0.1.0/opt-z01-closure3`, Linux x86-64 E2B `slime-linux-x64-v2`)

- **Base commit (frozen `origin/v0.1.0/integration`):** `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` (PR NOT merged during `#1655` freeze).
- **Scope:** strictly `crates/slime-migrate/` and `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_closure3_summary.json,open100_closure3_summary.json}` (prior Round 2, Wave 1, and Wave 2 JSON summaries preserved unchanged). Zero edits to compiler crates, runtime, stdlib, `slime-cli`, or `tools/ci_perf_baseline.json`. Zero `SLIME_PERF_OVERRIDE`. Zero `boat.dev` calls. Zero Mac Cargo builds.
- **Host:** E2B `slime-linux-x64-v2` (R1 `i2dik603dvpy8dyx5yqwg`, R2 `irs08leyysyt0d8frb6bz`; both auto-killed), `rustc 1.101.0`, `cargo 1.101.0`, `clang 23.1.8`, `Python 3.12.3`.

### Root Causes Fixed in `crates/slime-migrate/`

1. **Exact int-to-int `as` lowering via `.wrapping_to_<T>()` (`src/emit_expr.rs`):** Slime already implements exact two's-complement `.wrapping_to_<T>()` for all 12 integer types (`crates/slime-check/src/ty.rs:80`, verified on W32/W64 in `integer_conversions.rs:85`). Non-widening concrete `int -> int` `as` casts now lower to `.wrapping_to_<T>()` matching Rust `as` verbatim (eliminating both false `M_LOSSY_CAST` flags and silent trapping mismatches). Float->int, char narrowing, untyped overflowing literals, and unknown-source casts remain honestly flagged `M_LOSSY_CAST`.
2. **Safe-ref `CrateIndex`, `for` / iterator-closure inference, enum variant payload typing & cross-crate local dep indexing (`src/index.rs`, `src/emit_expr.rs`, `src/lib.rs`):**
   - Added unambiguous `safe_ref_depth` tracking for `fn`/`method`/`const`/`assoc_const`/`struct field` in `CrateIndex` and unified `is_proven_safe_deref` (clearing `*self.field`, `*get_ref()`, `*s.method()`, `*SAFE_CONST`, `**dbl`, while keeping raw pointers, `Box<T>`, `unsafe`, `mut`, over-derefs, and ambiguous collisions flagged `M_DEREF`).
   - Added unambiguous `enum` tuple/struct variant payload typing, safe-ref field scrutinees in `match`, `for` loop element typing (`as_bytes`/`bytes`/`chars`/`iter`/`Vec`/`[T]`), iterator-combinator closure parameter typing/safe-ref propagation (excluding `.copied()`/`.cloned()`/`Box<T>`/`Ptr<T>`), unambiguous stdlib int/assoc-const/mem returns (`MIN`/`MAX`/`BITS`, `size_of`/`align_of`, `checked_*`, `abs_diff`, `ilog*`, `T::from`), and fixed `u8`/`char::to_ascii_{lowercase,uppercase}` returning `String` instead of `u8`/`char`.
   - Added conservative `CrateIndex::merge_from` across local Cargo `[dependencies]` `{ path = "..." }` crates (`depth < 3`, cycle-safe, collisions degrade to `None`).
   - **R2 review fixes (`#1820`):** tightened `Box<` guards to `contains("Box<")` across `for` safe-ref binding (`is_proven_safe_iter_ref` + `elem_ty`), `is_proven_safe_ref_scrutinee`, `bind_pat_safe_refs`, and `infer_iter_closure_hint`; stopped `Pat::TupleStruct` and `Pat::Struct` from falling back to `depth = 1` when field type is unknown (`None`) and resolved multi-segment struct paths (`mymod::Inner`) via `field_type` fallback; checked `lookup_local_info` before `index.fn_ret*` in `Expr::Call` so local fn-pointer params shadow free functions.
3. **`Pat::Slice` lowering (`src/emit_expr.rs`):** lowers `let ... else` and `match` slice patterns (`[]`, `[x]`, `[a, b, rest @ ..]`, `[rest @ .., tag, n]`, `Some([...])`, nested `Pat::TupleStruct`, arm guards) into length-guarded `if`/`match` blocks with explicit `usize` range bounds (`t[k..t.len()]`) matching Slime syntax, clearing `behavior_diff.slime`, `commands/keep/mod.slime`, and `layout_facts.slime`. Unsupported shapes (nested `Pat::Slice`, `Pat::Or` w/ slice, multiple `..`, `while let` slices, nested `Pat::Ident` `subpat` inside `Pat::TupleStruct`) remain honestly flagged `M_UNSUPPORTED_PAT`.
   - **R2 review fixes (`#1820`):** added `is_plain_binding_ident` so unit enum variants (`None`, uppercase idents) and indexed `const`s route through `match`/`if let` rather than `let None = ...` (`E0320`); replaced the ill-typed `()` non-catchall fallback `{ assert false, ... }` with `Ty::Never`-typed `{ loop { assert false, "unreachable match arm" } }` (traps immediately via `TrapCode::AssertFailed` on unmatched lengths); rejected `pi.subpat.is_some()` inside nested `Pat::TupleStruct` slice elements.
4. **Submodule cycle breaker & `super.` rewriting (`src/lib.rs`, `src/emit.rs`, `src/emit_item.rs`):** generalized `plan_cycle_breaks` + `rewrite_crate_use` to break `mod.rs -> child -> mod` cycles (e.g. D06's `forms.targets -> forms.targets.parse -> forms.targets` and `use super::PostfixStep` in `forms/expression/{control,postfix}.slime`) via `<dir>/_crate_root.slime` sibling modules with 100% comment partition. R2 extended `is_direct_child` to recognize solo `src/a/b/mod.rs` children importing `super::*`.
5. **Honest per-function telemetry (`src/emit.rs`, `src/lib.rs`, `src/main.rs`):** added `dirty_prod_by_diag` (unique dirty prod fns per `M_*` code) and `trusted_only_dirty_prod` (reported **separately** alongside strict `prod_fns_clean` / `clean_prod_pct()`, NEVER folding `M_UNSAFE` into clean). R2 replaced scalar `current_fn`/`current_fn_diag_start` with `fn_stack: Vec<(String, BTreeSet<String>)>` so nested `Stmt::Item(Item::Fn)` items never leak diagnostics into enclosing functions or erase an outer `M_UNSAFE` (enforcing `dirty_prod_by_diag[k] <= diag_counts[k]` on both corpora: `OPEN-100` `M_NEVER_TYPE` `18 > 14` -> `14 <= 14`).

### Wave 2 vs Wave 3 R2 Side-by-Side (Linux x86-64)

| Metric | Wave 2 (`d8070198`, PR #146) | Wave 3 R2 (`aefd1c00`, `v0.1.0/opt-z01-closure3`) | Delta |
| --- | ---: | ---: | ---: |
| `slime-syntax` honest M-clean prod fns | `308 / 336 (91.67%)` | **`361 / 399 (90.48%)`** (post-D06 `+63` fns; `-1` vs R1 `M_DEREF` fix) | **`>= 90%`** |
| `slime-syntax` comments preserved | `1,016 / 1,016 (100.00%)` | **`1,225 / 1,225 (100.00%)`** | exact |
| `slime-syntax` `E01xx`/`E0202`/`E0203`/`E0212` | `0 / 0 / 0 / 0` | **`0 / 0 / 0 / 0`** (`11` `E0211`, `3` `E0321`) | exact |
| `SLIME-26` single-file zero `E01xx` | `1,360 / 1,380 (98.55%)` (`12` unique) | **`1,583 / 1,595 (99.25%)`** (`7` unique across 4 files, `77` raw) | **+0.70 pp (-5 unique)** |
| `SLIME-26` honest strict M-clean prod fns | `6,452 / 10,315 (62.55%)` | **`8,725 / 12,799 (68.17%)`** (+`73` `trusted_only_dirty_prod`) | **+5.62 pp** |
| `SLIME-26` `M_LOSSY_CAST` occurrences | `5,900` | **`3,730`** (on +24% larger codebase) | **-2,170 (-36.8% raw)** |
| `SLIME-26` clean test fns / comments | `3,499 / 5,377` / `24,059 / 24,092` | **`4,335 / 6,443 (67.28%)`** / **`30,066 / 30,092 (99.91%)`** | **+0.05 pp comments** |
| `SLIME-26` trusted crates / obligations | `2 / 116` | `2 / 118` (2 new obligations in `aefd1c00`) | exact |
| `OPEN-100` single-file zero `E01xx` | `1,238 / 1,253 (98.80%)` (`38` total) | **`1,240 / 1,253 (98.96%)`** (`40` unique, `68` raw) | **+0.16 pp** |
| `OPEN-100` honest strict M-clean prod fns | `11,385 / 17,553 (64.86%)` | **`11,955 / 17,553 (68.11%)`** (+`1,063` `trusted_only_dirty_prod`) | **+3.25 pp (+570 fns)** |
| `OPEN-100` `M_LOSSY_CAST` / `M_DEREF` / `M_AMBIGUOUS_NOT` | `3,801` / `3,717` / `576` | **`1,899` / `3,683` / `567`** | **-50.0% / -34 / -9** |
| `OPEN-100` clean test fns / comments | `4,129 / 7,376` / `84,949 / 87,139` | **`4,245 / 7,376 (57.55%)`** / **`84,992 / 87,139 (97.54%)`** | **+1.57 pp / +43 cmts** |
| `OPEN-100` trusted crates / obligations | `66 / 4,067` | **`66 / 4,067`** | exact (`0` dropped) |

*(Reconciliation note on R1 `slime26_closure3_summary.json` `slime_e01xx_unique: 11` vs `7`: R1's sweep deduped unnormalized `primary_span.file`, double-counting `slime_hir/src/const_norm.slime`'s 4 `E0101` errors under both absolute and relative paths. R2 normalizes `primary_span.file` relative to `out_root` and reports `7` exact canonical unique errors across 4 files.)*

### Wave 3 R2 `dirty_prod_by_diag` Pareto (unique dirty prod fns) & `E02xx` Min-Diag Pareto

- **`SLIME-26` top unique dirty prod fns:** `M_DEREF` (`1,278`), `M_LOSSY_CAST` (`1,137`), `M_AMBIGUOUS_NOT` (`773`), `M_CLONED_COPIED` (`733`), `M_IMPL_TRAIT` (`464`), `M_FORMAT_SPEC` (`420`), `M_TO_OWNED` (`332`), `M_RAW_PTR` (`177`), `M_DYN_TRAIT` (`134`), `M_SHARED_PTR` (`93`), `M_STRUCT_UPDATE` (`89`), `M_UNSUPPORTED_PAT` (`67`).
- **`OPEN-100` top unique dirty prod fns:** `M_UNSAFE` (`1,787`), `M_DEREF` (`1,550`), `M_QUALIFIED_PATH` (`1,205`, led by `num-traits`), `M_LOSSY_CAST` (`710`), `M_RAW_PTR` (`607`), `M_CFG_ATTR` (`583`), `M_IMPL_TRAIT` (`400`), `M_AMBIGUOUS_NOT` (`224`), `M_DYN_TRAIT` (`174`), `M_MACRO_UNEXPANDED` (`164`), `M_CAST` (`153`), `M_UNINIT_LET` (`132`).
- **Invariant check:** `dirty_prod_by_diag[k] <= diag_counts[k]` holds for **every** diagnostic code on both corpora (`anomalies = []`; `OPEN-100` `M_NEVER_TYPE`: `14 <= 14`).
- **Smallest whole-pkg `slime check` blockers:**
  - `SLIME-26`: `slime-fuzz` (`1x E0212`), `slime-store` (`1x E0212`), `slime-hir` (`8x E0101, 1x E0203, 1x E0210, 1x E0212`), `slime-mir` (`2x E0210, 1x E0212`), `slime-diagnostics` (`6x E0211, 1x E0321`), `slime-syntax` (`11x E0211, 3x E0321`).
  - `OPEN-100`: 6 of the 8 min-1-diag crates (`alloc-no-stdlib`, `alloc-stdlib`, `bitflags`, `bstr`, `either`, `ppv-lite86`) hit `1x E0212`, `cfg-if` hits `1x E0318`, `lazy_static` hits `1x E0203`.

### Verification (Linux x86-64 E2B R2 `irs08leyysyt0d8frb6bz`)

- `cargo check --release --locked -p slime-migrate --all-targets`: **0 warnings, 0 errors**.
- `cargo clippy --locked -p slime-migrate --all-targets -- -D warnings`: **0 warnings, 0 errors** (incl. MSRV 1.80 clean).
- `cargo test --release --locked -p slime-migrate --no-fail-fast`: **77 / 77 passed (`TEST_RC=0`, 0 failed, 0 ignored)** (`z01_closure2_regressions` **5/5**, `z01_closure2_rev_adversarial` **6/6**, `z01_closure3_regressions` **9/9** incl. live `slime run` for `.wrapping_to_<T>()`, `Pat::Slice`, `None => -99`, `rest_only`, `both_ends_rest`, `non_exhaustive_trap` trap verification, `bad_nested_subpat`, 6 `M_DEREF` adversarial probes, nested `fn_stack` accounting + `outer_hides_unsafe`, and solo `src/a/b/mod.rs` cycle break, `z01_closure_regressions` **5/5**, `z01_closure_rev_adversarial` **5/5**, `z01_differential_parity` **3/3**, `z01_review_adversarial` **16/16**, `z01_review_round2` **11/11**, `z01_round2_regressions` **7/7**, `z01_translate_unit` **10/10**). Legacy concrete `int -> int` cast assertions in `z01_round2_regressions.rs`, `z01_review_adversarial.rs`, and `z01_closure2_rev_adversarial.rs` were tightened to assert exact `.wrapping_to_<T>()` while preserving `M_LOSSY_CAST` on float/char/untyped-overflow/unknown casts.
- **Note on `E2B_EXIT=1`:** `run_z01_w3.sh` printed `TEST_RC=0`, passed both Python invariant assertions, and wrote the full 5.04 MB JSON output cleanly after completing all tests, `SLIME-26`, `OPEN-100`, `E01xx` sweeps, and `E02xx` Pareto; sandbox auto-killed.
- **Remaining honest gaps (Z01 stays provisional until met!):** `SLIME-26` (`68.17%`) and `OPEN-100` (`68.11%`) remain below `>= 90%` strict non-`unsafe` M-clean; whole-package `slime check`/tests remain `0/26` and `0/100` (`E0212` sibling cycles, `E0211` std/core traits, `E0321`/`E0318`/`E0203`, `4` remaining `SLIME-26` `E01xx` files incl. `const_norm.slime`, and `OPEN-100`'s `40` unique `E01xx`); macOS ARM64 Wave 2/3 parity rerun (`wrap_mix`/`collatz`) and Windows/Linux ARM64 runs remain unrun.

## Z01 Closure Wave 4 (`v0.1.0/opt-z01-closure4`, Linux x86-64 E2B `slime-linux-x64-v2`)

- **Base commit (frozen `origin/v0.1.0/integration`, Candidate #2):** `dcf92ece83ff6f153a97d78456b8a76f50d6c7f2` (PR NOT merged during freeze).
- **Scope:** strictly `crates/slime-migrate/` and `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_closure4_summary.json,open100_closure4_summary.json}` (all prior Wave 1/2/3 JSON summaries preserved unchanged). Zero edits to `slime-llvm`, `slime-cli`, `runtime/`, `slime-verify`, `slime-interop`, or `tools/ci_perf_baseline.json`. Zero `boat.dev` calls. Zero local Mac Cargo builds.
- **Host:** E2B `slime-linux-x64-v2` (final R2 run `iahfxr5augbfbrvdhtw45`, auto-killed; R1 `il2na048je376p8yv6y4v`, baseline `iabq32l5r8invnm5iz2qq`, and intermediate runs `isafcs9kethsnjypcsvgb`, `i93fwyfurojelgde1gilk`, `ip0wo20fh34zpii4zy134`, `i6tsuq2j6ve8atbfo0mm6`, `icllyenphx7pvsmw39squ`, `i2xgw8i951h1ktmrgiy1p`, `itvxf1zoij4we2kqylq9d` all auto-killed).

### Root Causes Fixed in `crates/slime-migrate/`

1. **`SLIME-26` final `E01xx` elimination & `Pat::Slice` expansion (`src/emit_expr.rs`):**
   - Lowered void/assignment arms in `try_render_slice_match_expr` (`{body}; _m_res = Some(()); _m_done = true`), clearing `slime-hir/src/const_norm.slime` and `num-bigint/src/big_digit.slime` (18/18 errors).
   - Routed `matches!` with `pat_has_slice` and `if let [pat] = expr` through `try_render_slice_match_expr`.
   - Added `Pat::Struct`, `Pat::Ident { subpat: Some(Pat::Struct | Pat::TupleStruct) }`, `Pat::Path` element checks, and `Pat::Tuple` with slice elements (preserving `M_UNSUPPORTED_PAT` on nested `subpat` inside `Pat::TupleStruct`, duplicate bindings, and nested slices).
2. **Sound crate-wide inference & `M_DEREF`/`M_LOSSY_CAST`/`M_AMBIGUOUS_NOT`/`M_TO_OWNED` reductions (`src/index.rs`, `src/emit_expr.rs`):**
   - Indexed unambiguous tuple-struct fields/ref depths, enum variant/struct ref depths, module-qualified function returns/ref depths (`collect_file_with_mod`), cycle-guarded `type_aliases` (4 hops), and `Item::Trait` signatures in `CrateIndex` (merging conservatively across local deps).
   - Added `Member::Unnamed` tuple-struct field lookup, `resolve_type_alias` (in `render_cast`, resolving `src_ty` only), `String::{from,new}`, `Set::new`/`Map::new` (rejecting `"unknown"` in `is_known_safe_container`), `Set::{insert,remove}` -> `bool`, `Map::{insert,get,get_mut}` -> `Option<V>` (never assuming `Map::insert` is `bool`!), `str`/`String` methods (`trim_*matches`, `to_lowercase`, `to_uppercase`, `replace`, `replacen`, `repeat`, `to_owned` — keeping `&[u8].to_owned()` flagged `M_TO_OWNED`), `Vec::pop`, `Option`/`Result` `as_ref`/`as_mut`, `get_mut`/`first_mut`/`last_mut`, `.count()`, and `map.entry(...).or_insert*`/`or_default` safe-ref propagation.
   - Unified iterator element/safe-ref inference in `ForIterInfo` / `infer_for_iter_info` / `bind_for_pat` (`.enumerate()`, `Map` `.iter()`/`.keys()`/`.values()`, `str` `.lines()`/`.split*()`, filter/take/skip/rev), while keeping `Box<T>`, raw pointers, `unsafe`, `.copied()`/`.cloned()`, and opaque `.insert()` honestly flagged.
3. **Module cycle & visibility breakers (`src/lib.rs`, `src/emit.rs`, `src/emit_item.rs`):**
   - Fixed `is_direct_child` for `src/lib.rs` children using `use super::Item`, added `has_root_glob_use`, and scoped submodule `sp.rewrites` strictly to descendants (clearing `slime-mir`'s `2x E0210`).
   - Added `plan_sibling_cycle_breaks` (Case 1: promote `mod.rs` `_crate_root` when all extracted items are public; Case 2: forward pure `pub use` re-exports; Case 3: extract disjoint leaf-file items into `_<slug>_shared.slime` with `extra_sibling_mods`/`extra_header_uses`), clearing `slime-fuzz` and `slime-store` `E0212` cycles.
   - **Caught and fixed in `run5 -> run7`:** registered `"_crate_root"` and `"{prefix_dot}._crate_root"` in `known_modules`, passed `tgt_active_rw` into Case 3 `hits_cycle` / `uem` / `em` (plus `em.known_modules`), removed `segs.len() == 1` blind spot in `resolve_use_target_mod`, and allowed `rewrite_crate_use` to match unprefixed root-file imports (skipping `dep_names`). This eliminated all spurious `crate -> <mod> -> _<mod>_shared -> crate` cycles across `slime-app`, `slime-io`, `slime-tasks`, `slime-math`, `aligned-vec`, `append-only-bytes`, `ar_archive_writer`, `byteorder`, `heck`, `num-integer`, `num-traits`, `rand_core`, and `rustc-hash`.
   - **R2 review soundness fixes (`#2049`):** added `Emitter::is_safe_non_ptr_ty` (resolving `type` aliases up to 16 hops with cycle guard and scanning identifier type tokens to fail closed on `unknown`, `Ptr<`, `MutPtr<`, `Box<`, and generic/chained/wrapped pointer aliases), replaced all raw `!contains("Ptr<") && !contains("Box<")` / `safe_elem_is_ref` checks across `emit_expr.rs` (incl. `is_positively_non_raw`, `safe_ref_depth_of_expr`, `is_proven_safe_ref_scrutinee`, `infer_for_iter_info`, `bind_for_pat`, and `bind_pat_safe_refs_typed`), resolved aliases in `Pat::Tuple`/`Pat::Slice`, and required `Option<` / `Result<` (fail-closed) before propagating safe refs through unqualified `Some(..)`/`Ok(..)` patterns. Restored `+78` honest `M_DEREF` occurrences on `SLIME-26` (`+19` dirty fns) and `+202` on `OPEN-100` (`+3` dirty fns, closing a pre-existing Wave 3 fail-open `Some`/`Ok` gap too), while alias resolution in `Pat::Tuple`/`Pat::Slice` also cleared 4 `M_TO_OWNED`, 1 `M_AMBIGUOUS_NOT`, and 1 `M_LOSSY_CAST` on `SLIME-26`.

### `dcf92ece` Baseline vs Wave 4 R2 Side-by-Side (Linux x86-64 E2B `slime-linux-x64-v2`)

| Metric | `dcf92ece` Baseline | Wave 4 R2 (`v0.1.0/opt-z01-closure4`) | Delta |
| --- | ---: | ---: | ---: |
| `SLIME-26` single-file zero `E01xx` | `1,637 / 1,649 (99.27%)` (`7` unique / 4 files) | **`1,649 / 1,649 (100.00%)`** (`0` raw, `0` unique) | **+0.73 pp (0 E01xx!)** |
| `SLIME-26` honest strict M-clean prod fns | `8,932 / 13,128 (68.04%)` | **`9,348 / 13,128 (71.21%)`** | **+3.17 pp (+416 fns)** |
| `SLIME-26` `trusted_only_dirty_prod` *(separate)* | `74` | **`74`** | exact (never folded) |
| `SLIME-26` clean test fns / comments | `4,523 / 6,742` / `30,815 / 30,841` | **`4,563 / 6,742 (67.68%)`** / **`30,817 / 30,841 (99.92%)`** | **+40 fns / +2 cmts** |
| `SLIME-26` trusted crates / obligations | `2 / 118` | **`2 / 118`** | exact (`0` dropped) |
| `SLIME-26` `M_UNSAFE` / `M_RAW_PTR` *(occ / fns)* | `87 / 55` · `499 / 180` | **`87 / 55` · `499 / 180`** | exact (unchanged) |
| `SLIME-26` `M_DEREF` / `M_LOSSY_CAST` / `M_AMBIGUOUS_NOT` | `4,581` / `3,793` / `1,985` | **`3,750` / `3,017` / `1,614`** | **-831 / -776 / -371** |
| `SLIME-26` `M_TO_OWNED` / `M_UNSUPPORTED_PAT` | `691` / `108` | **`514` / `61`** | **-177 / -47** |
| `OPEN-100` single-file zero `E01xx` | `1,240 / 1,253 (98.96%)` (W3: `68` raw / `40` uniq) | **`1,243 / 1,253 (99.20%)`** (`28` raw, `15` unique) | **+0.24 pp (-25 uniq)** |
| `OPEN-100` honest strict M-clean prod fns | `11,955 / 17,553 (68.11%)` | **`12,001 / 17,553 (68.37%)`** | **+0.26 pp (+46 fns)** |
| `OPEN-100` `trusted_only_dirty_prod` *(separate)* | `1,063` | **`1,064`** | `+1` (never folded) |
| `OPEN-100` clean test fns / comments | `4,245 / 7,376` / `84,992 / 87,139` | **`4,275 / 7,376 (57.96%)`** / **`85,012 / 87,139 (97.56%)`** | **+30 fns / +20 cmts** |
| `OPEN-100` trusted crates / obligations | `66 / 4,067` | **`66 / 4,067`** | exact (`0` dropped) |
| `OPEN-100` `M_UNSAFE` / `M_RAW_PTR` / `M_QUALIFIED_PATH` | `3,264 / 1,787` · `1,460 / 607` · `1,867 / 1,205` | **`3,264 / 1,787` · `1,460 / 607` · `1,867 / 1,205`** | exact (unchanged) |
| `OPEN-100` `M_DEREF` / `M_LOSSY_CAST` / `M_AMBIGUOUS_NOT` | `3,683` / `1,899` / `567` | **`3,825` / `1,850` / `520`** | **+142 / -49 / -47** *(honest R2)* |
| `OPEN-100` `M_TO_OWNED` / `M_UNSUPPORTED_PAT` | `56` / `73` | **`50` / `66`** | **-6 / -7** |
| `slime-syntax` honest strict M-clean prod fns | `361 / 399 (90.48%)` | **`368 / 399 (92.23%)`** | **+1.75 pp (+7 fns)** |
| `slime-syntax` test fns / comments / `slime check` | `65 / 89` · `1,225 / 1,225` · `14` (`11 E0211, 3 E0321`) | **`66 / 89` · `1,225 / 1,225` · `14` (`11 E0211, 3 E0321`)** | `0 E01xx/E0202/E0203/E0212` |

*(Notes: `OPEN-100` `E01xx` deduplication maps each `slime.toml` package name and `-`/`_` variant to its directory name, yielding exactly 15 unique canonical errors across 6 files: `rand-0.9.5/src/rng.slime` 5 [`where [T]: Fill`], `url-2.5.9/src/parser.slime` 5 [unexpanded pattern macro], `arbitrary-1.5.0/src/tests.slime` 2 [chained comparison], `anyhow-1.0.105/tests/ui/wrong-interpolation.slime` 1 [intentional UI fail test], `smol_str-0.3.7/src/_crate_root.slime` 1, and `uuid-1.30.0/src/parser.slime` 1. Baseline whole-package `slime check` counts at `dcf92ece` are not compared numerically because the baseline probe omitted the `<pkg_dir>` argument; against Wave 3's recorded `e02_pareto`, `slime-fuzz` and `slime-store` now have `0 E0212`, `slime-mir` dropped from `2 E0210, 1 E0212` to `1 E0212`, and `slime-math` dropped to `1 E0203`.)*

### Wave 4 R2 `dirty_prod_by_diag` Pareto & `E02xx` Status

- **Invariant check:** `dirty_prod_by_diag[k] <= diag_counts[k]` holds for every code on both corpora (`anomalies = []`).
- **`SLIME-26` top unique dirty prod fns:** `M_DEREF` (`1,136`), `M_LOSSY_CAST` (`880`), `M_CLONED_COPIED` (`773`), `M_AMBIGUOUS_NOT` (`583`), `M_IMPL_TRAIT` (`468`), `M_FORMAT_SPEC` (`434`), `M_TO_OWNED` (`256`), `M_RAW_PTR` (`180`), `M_DYN_TRAIT` (`134`), `M_SHARED_PTR` (`98`), `M_STRUCT_UPDATE` (`95`), `M_UNSAFE` (`55`).
- **`OPEN-100` top unique dirty prod fns:** `M_UNSAFE` (`1,787`), `M_DEREF` (`1,522`), `M_QUALIFIED_PATH` (`1,205`), `M_LOSSY_CAST` (`687`), `M_RAW_PTR` (`607`), `M_CFG_ATTR` (`583`), `M_IMPL_TRAIT` (`400`), `M_AMBIGUOUS_NOT` (`215`), `M_DYN_TRAIT` (`174`), `M_MACRO_UNEXPANDED` (`164`), `M_CAST` (`153`), `M_UNINIT_LET` (`132`).
- **Trust boundaries unchanged:** `SLIME-26` `M_EXTERN_FN` (`17 / 0`), `M_INLINE_ASM` (`4 / 0`); `OPEN-100` `M_EXTERN_FN` (`39 / 3`), `M_EXTERN_ITEM` (`1 / 0`), `M_STATIC_MUT` (`6 / 0`), `M_INLINE_ASM` (`11 / 9`).
- **Whole-pkg `slime check`:** `0/26` (`SLIME-26`, `2,748` total diags; `15` pkgs with `E0212`, `10` with `E0210`; smallest: `slime-math` `1 E0203`, `slime-mir` `1 E0212`, `slime-hir` `3`, `slime-fuzz` `6`, `slime-diagnostics` `7`, `slime-interop` `7`, `slime-app` `11`, `slime-syntax` `14`) and `0/100` (`OPEN-100`, `1,610` total diags; `27` pkgs with `E0212`, `8` with `E0210`, only `3` `_shared.slime` files emitted across all 100 crates; smallest: `bitflags`, `bstr`, `cfg-if`, `lazy_static`, `ppv-lite86`, `tinyvec`, `walkdir`, `which` at `1` diag each).

### Verification (Linux x86-64 E2B R2 `iahfxr5augbfbrvdhtw45`)

- `cargo clippy --locked -p slime-migrate --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `cargo build --release --locked -p slime-cli -p slime-migrate`: **PASS** (`5m 52s`).
- `SLIME_BIN="$SLIME" cargo test --release --locked -p slime-migrate --no-fail-fast`: **`TEST_RC=0`, 87 / 87 passed** (12/12 integration test binaries; `z01_closure4_regressions` **4/4**, incl. live `slime run` slice edge cases, all 5 cycle/visibility shapes incl. `slime-app` `_crate_root` + `pub use` non-regression and sibling cycle using `_crate_root`, sound inference + negative controls, and `wave4_r2_alias_raw_ptr_box_and_custom_some_ok_keep_m_deref` covering `RawPtr`/`MyBox`/`GenericRawPtr<u8>`/5-hop/`MyOptRaw` aliases and custom `MyOpt::Some`/`MyRes::Ok` enums; `z01_round2_regressions` **7/7** and `z01_w3_review_adversarial` **6/6** updated only where Wave 4 genuinely lowered previously unsupported cases while keeping opaque/unsupported controls flagged).
- **3-kernel parity (`wrap_mix`, `fib_iter`, `collatz`):** not re-run in Wave 4 because `try_emit_guarded_branchless_while` and all compiler/runtime codegen paths are untouched.
- **Note on `E2B_EXIT=1`:** same post-python runner quirk seen in Wave 3 after `TEST_RC=0`, passing `anomalies=[]`, and writing/pulling all 3 JSON outputs cleanly; sandbox auto-killed.
- **Remaining honest gaps (Z01 stays provisional until met!):** `SLIME-26` (`71.21%`) and `OPEN-100` (`68.37%`) remain below `>= 90%` strict non-`unsafe` M-clean; whole-package `slime check` remains `0/26` and `0/100` (`E0202`/`E0203` external deps, `E0211` std/core traits, remaining `E0212` cycles such as `borrow -> borrow.checks -> borrow`, `E0321`/`E0324`/`E0316`, and `OPEN-100`'s `15` unique `E01xx`). Windows and Linux ARM64 remain unrun.

## Wave 5 (Merged) & Wave 1J Fix Addendum

- **Merged Wave 5 on `v0.1.0/integration` (prior to Wave 1J):** commits `7a58d3d7` (module re-export/cycle/`#[path]` fixes and sound inference), `02a59c55` (transitive fail-closed `copy_types` and private `pub(self)`), and blind review tests `ccaac220` (`crates/slime-migrate/tests/z01_closure5_regressions.rs` + `z01_review_cedar_wave5_adversarial.rs`). *(Note: Wave 5 summary JSONs were not committed in those PRs; no unmeasured corpus percentages are fabricated here.)*
- **Wave 1J (`v0.1.0/feat/w1j-z01-z02-z03`, base `9d753c4b`):**
  - Fixed `crates/slime-migrate/src/verify.rs` `count_json_diagnostics`: clean package JSON objects such as `{"ok":true,"package":"demo","packages":1}` (with neither `"severity"` nor `"code"` and no `"error":`) now return `0` instead of `1`, while error-severity arrays, `"code"` diagnostics, and contradictory/failure JSON objects still count strictly.
  - Added unit test `verify::tests::count_json_diagnostics_handles_clean_pkg_objects_and_errors`.
- **Verified (exit 0, macOS `arm64`, `SLIME_BIN` release binary):**
  - `cargo test --locked --offline -p slime-migrate --no-fail-fast`: **98 / 98 passed** (1 unit test + `z01_closure2_regressions` 5/5 + `z01_closure2_rev_adversarial` 6/6 + `z01_closure3_regressions` 9/9 + `z01_closure4_regressions` 4/4 + `z01_closure5_regressions` 6/6 + `z01_closure_regressions` 5/5 + `z01_closure_rev_adversarial` 5/5 + `z01_differential_parity` 3/3 + `z01_review_adversarial` 16/16 + `z01_review_cedar_wave5_adversarial` 4/4 + `z01_review_round2` 11/11 + `z01_round2_regressions` 7/7 + `z01_translate_unit` 10/10 + `z01_w3_review_adversarial` 6/6).
  - `cargo clippy --locked --offline --no-deps -p slime-migrate -p slime-port --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- **Still open:** `SLIME-26`/`OPEN-100` whole-package `slime check` (`0/26`, `0/100`), `>= 90%` strict M-clean, Wave 5 corpus JSON rerun, and Linux/Windows parity reruns.

## Wave 4B (`v0.1.0/feat/w4b-z01-migrate`, base `eb366bff`)

- **Scope:** strictly `crates/slime-migrate/` (`src/{emit,emit_expr,emit_item,lib}.rs`, `tests/z01_w4b_regressions.rs`) and `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_w4b_summary.json}`. Zero edits to compiler crates, runtime, stdlib, `slime-cli`, or `verify.rs`. Zero `SLIME_PERF_OVERRIDE`. Zero personal paths in committed files.
- **Host:** macOS `arm64`, release `slime-migrate` and `slime-cli` built with `--locked --offline`.

### Changes

1. **Boolean-context `!` proof (`src/emit_expr.rs`):** added `Emitter::render_bool_expr` invoked only in Rust boolean syntactic slots (`if`/`while` conditions, `&&`/`||` operands, `match` arm guards, and single-arg predicate closures for `any`/`all`/`find`/`filter`/`position`/`rposition`/`take_while`/`skip_while`/`partition`/`retain`). Known integer `!expr` still emits `~expr`; non-boolean value-position `!unknown` and `(!unknown) == 0` stay honestly flagged `M_AMBIGUOUS_NOT`.
2. **Lossless W32/W64 widening casts (`src/emit_expr.rs`):** added `("u32", "usize")`, `("i32", "isize")`, `("usize", "u64" | "u128" | "i128")`, and `("isize", "i64" | "i128")` to `is_widening_cast_safe`. Lossy float/char/unknown casts remain honestly flagged `M_LOSSY_CAST`.
3. **`.zip()` & container closure element-ref inference (`src/emit_expr.rs`):** added `"zip"` to `infer_for_iter_info` (returning `ForIterInfo::Tuple`) and safe container element-ref hints for `sort_by_key`/`dedup_by_key`/`retain` (plus `max_by_key`/`min_by_key`/`inspect` iter hints).
4. **Parent `use super::*` glob expansion (`src/{emit,emit_item,lib}.rs`):** added `compute_super_glob_lines` + `Emitter::super_glob_lines` (dropping the `submod_by_rel` requirement so `mod.rs` hubs without local declarations expand cleanly) and filtered `implicit_dep_mods` against roots already imported by `super_glob_lines` (preventing shadowing `E0203`). Broke `slime-hir`'s `hir -> hir.builtin -> hir` cycle cleanly (leaving mutually recursive `hir.expr -> hir.items -> hir.expr`).

### `eb366bff` Baseline vs Wave 4B Side-by-Side (`SLIME-26`, macOS `arm64`)

Full JSON summary: [`slime26_w4b_summary.json`](slime26_w4b_summary.json).

| Metric | `eb366bff` Baseline | Wave 4B | Delta |
| --- | ---: | ---: | ---: |
| Strict M-clean prod fns | `10,441 / 14,366 (72.68%)` | **`10,622 / 14,366 (73.94%)`** | **`+181 (+1.26 pp)`** |
| Clean test fns | — | **`5,613 / 8,214 (68.33%)`** | — |
| Comments preserved | — | **`34,918 / 34,933 (99.96%)`** | — |
| `M_AMBIGUOUS_NOT` | `1,443` | **`508`** | **`-935 (-64.8%)`** |
| `M_DEREF` | `4,125` | **`4,058`** | **`-67`** |
| `M_LOSSY_CAST` | `3,295` | **`3,287`** | **`-8`** |
| `M_CLONED_COPIED` / `M_TO_OWNED` | `1,399` / `547` | `1,399` / `547` | exact |
| `M_UNSAFE` / `M_RAW_PTR` | `89` / `540` | **`89` / `540`** | exact (unchanged) |
| Trusted crates / obligations | — | **`2 / 123`** | intact |
| `slime-syntax` M-clean prod fns | `398 / 427 (93.21%)` | **`400 / 427 (93.68%)`** | `+2` |
| `slime-cranelift` M-clean prod fns | `360 / 759 (47.43%)` | **`364 / 759 (47.96%)`** | `+4` |
| Whole-package `slime check` OK | `0 / 26` | `0 / 26` | `hir -> hir.builtin -> hir` broken; `hir.expr <-> hir.items` remains |

### Verification Commands & Results

```sh
cargo build --locked --offline --release -p slime-migrate
cargo clippy --locked --offline --no-deps -p slime-migrate --all-targets -- -D warnings
SLIME_BIN="$CARGO_TARGET_DIR/release/slime" cargo test --release --locked --offline -p slime-migrate --test z01_w4b_regressions --test z01_review_adversarial --test z01_review_round2 --test z01_closure2_regressions --test z01_closure3_regressions --test z01_closure4_regressions --test z01_closure5_regressions --test z01_review_cedar_wave5_adversarial --test z01_differential_parity --test z01_round2_regressions --test z01_translate_unit --test z01_w3_review_adversarial --test z01_closure2_rev_adversarial --test z01_closure_regressions --test z01_closure_rev_adversarial --lib
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `cargo clippy --locked --offline --no-deps -p slime-migrate --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `z01_w4b_regressions`: **3 / 3 passed** (`bool_context_not_eliminates_ambiguous_not_soundly_and_preserves_non_bool_flags`, `w32_w64_widening_casts_zip_and_sort_by_key_are_clean_and_lossy_stays_flagged`, `super_glob_expansion_breaks_mod_reexport_cycle_cleanly`).
- Prior `slime-migrate` suites (15 test targets + lib unit test, run against `release/slime`): **96 / 96 passed**.
- **Pre-existing unrelated failure (untouched `verify.rs`):** `z01_review_spruce_w1j_adversarial::error_and_contradictory_json_must_report_nonzero_diagnostics` fails on `{"ok":false}` returning `0` on `eb366bff`.
- **Honest open gaps:** `SLIME-26` whole-package `slime check` remains `0 / 26` due to mutually recursive sibling modules (`E0212` in `slime-hir`, `slime-mir`), Rust std/core traits (`E0211`: `fmt.Display`, `std.error.Error`, `IntoIterator`, `Default`, `PartialOrd`, `Ord`, `Drop`, `From`), and const expressions (`E0321`/`E0324`); `SLIME-26` strict M-clean (`73.94%`) remains below `>= 90%`; `OPEN-100` was not re-run in this macOS pass; Linux/Windows reruns remain open.

## January 1 struct updates, defaults and copied lookups

The base was `68a02adc`. Controls landed in `85014884`, `317f133b`, `9f261c97` and `88019ea3`. Production fixes landed in `b6e233b0`, `8b56747d` and `10ab5b53`. Isolated Cargo target discovery landed in `b5c7bf2c`. The host ran macOS 27.3.1 arm64, Rust and Cargo 1.100.1 and the optimized Slime compiler from `34fcce2f`.

Before the changes, native Rust tests passed. Slime output repeated a side-effecting base call once per inherited field, omitted constructor bases, failed to resolve handwritten `Default` with E0211 and raised six `M_CLONED_COPIED` diagnostics on the lookup fixture. Native Slime updates now evaluate a computed base once. The translator explicitly sequences values when all fields may be supplied, preserving Rust side effects even when Slime could omit the base. Both derived and handwritten defaults use the concrete type. Typed collection lookups preserve missing keys and empty slices. Unproven copies, raw pointers and user-defined clone behavior still require review.

All five unedited Rust fixture tests passed in Rust and Slime. The two checks for those fixtures and the negative ownership control also passed. Across the migration crate, 111 checks passed initially and five in two suites required the compiler beside the migration binary. Both suites passed after staging the same optimized binary there, for 116 distinct passing checks. After the lookup code was factored, the 52 directly affected checks and strict Clippy passed.

On the same 26-crate input, functions without a translator diagnostic rose from 10,637 to 10,812 of 14,390 production functions (73.92% to 75.14%) and from 5,638 to 6,071 test functions. Struct update diagnostics went from 1,217 to zero. Copy and clone diagnostics went from 1,402 to 1,103. Both runs had zero Rust parse errors and retained 123 obligations. The release binary shrank from 2,981,440 to 2,979,728 bytes. Single concurrent batch wall times were 44.706 s and 46.059 s (+3.0%). This warrants a quiet qualification run. The baseline and updated JSON SHA-256 digests were `87b67b2758b5d812f01d8457b477ac9b40de9ef34b624e01305424587161aa73` and `47abd1ad3918c6ad7d811c1a97fc9c83f0f28d3cd3ff31ddb207d7dac120dbe8`.

Set `SLIME_BIN` to the optimized compiler, `CARGO_TARGET_DIR` to an isolated build directory and `BASE` to a checkout of `68a02adc`.

```sh
cargo build --manifest-path "$BASE/Cargo.toml" --locked --offline --release --target-dir "$CARGO_TARGET_DIR/baseline" -p slime-migrate -p slime-port
cargo build --locked --offline --release -p slime-migrate -p slime-port
cargo test --locked --offline -p slime-migrate --test z01_updates
cp -n "$SLIME_BIN" "$CARGO_TARGET_DIR/debug/slime"
cargo test --offline --locked -p slime-migrate --tests --no-fail-fast
cargo test --offline --locked -p slime-migrate --test z01_updates --test z01_review_cedar_wave5_adversarial --test z01_round2_regressions --test z01_closure5_regressions --test z01_review_adversarial --test z01_review_round2
cargo clippy --offline --locked -p slime-migrate -p slime-port --no-deps --all-targets -- -D warnings
python3 -c 'import json; print(*(f"crates/{x}" for x in json.load(open("docs/v0.1.0/evidence/orders/Z01/slime26_w4b_summary.json"))["e02_pareto"]), sep="\n")' > "$CARGO_TARGET_DIR/slime26.txt"
time "$CARGO_TARGET_DIR/baseline/release/slime-migrate" batch "$CARGO_TARGET_DIR/slime26.txt" -o "$CARGO_TARGET_DIR/baseline/slime26" --json > "$CARGO_TARGET_DIR/baseline/slime26.json"
time "$CARGO_TARGET_DIR/release/slime-migrate" batch "$CARGO_TARGET_DIR/slime26.txt" -o "$CARGO_TARGET_DIR/final26" --json > "$CARGO_TARGET_DIR/final26.json"
wc -c "$CARGO_TARGET_DIR/baseline/release/slime-migrate" "$CARGO_TARGET_DIR/release/slime-migrate"
```

Z01 stays provisional. The batch measured translator diagnostics only. The 90% unedited target, whole-package checks, all translated tests, 100 open crates, target platforms and performance within 5% remain open. Package import cycles and unsupported library dependencies still need work.
