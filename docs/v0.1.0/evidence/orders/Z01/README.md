# Z01 · Turn Rust code into Slime code — Evidence

- **Agent:** `z01-builder`
- **Branch:** `v0.1.0/work/Z01-turn-rust-code-into-slime-code`
- **Base commit (`origin/v0.1.0/integration`):** `cddde5998285036aa9d90880838623171639439f` (merged `4d2f916513926c98cecec934071f3fae9361b367` [`G11`] before push; merged `6fea81c63b8c044828762a5e57dcf8ab76deed3c` [`M01`] before PR submit)
- **Implementation commit (Linux + macOS verified):** `8bc53aa9a52532bd31526d02b39e5b043b31789b`
- **Owned crate & scope:** `crates/slime-migrate/` (standalone library + CLI `slime-migrate`), `Cargo.toml` (+1 workspace member line), `Cargo.lock` (+9 lines referencing already-locked `proc-macro2`, `quote`, `syn 2.0.119`), `docs/v0.1.0/evidence/orders/Z01/{README.md,slime26_summary.json,open100_summary.json}`. Zero edits to any compiler crate, runtime, stdlib, `slime-cli`, or `tools/ci_perf_baseline.json` (0.000% compiler/app binary impact).
- **Scorecard rows:** `A01`, `A21`, `A42`.
- **No `SLIME_PERF_OVERRIDE` used.** Zero new third-party dependencies added.

## Hosts and Toolchains

- **macOS ARM64 (`arm64-apple-darwin`):** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew `clang 23.1.8`, `Python 3.15.3`, `Node v26.15.1`.
- **Linux x86-64 (`boat.dev --from slime-v010-base --type large`, kernel `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`, sandbox `bx_x5b5dwet`, deleted after run):** `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, Ubuntu `clang 23.1.8`, `Python 3.12.3`, `Node v24.22.1`.

## Deliverable (`crates/slime-migrate/`)

| File | Responsibility |
| --- | --- |
| `src/lib.rs` | `MigrateOptions`, `TranslatedModule`, `CrateReport`, `translate_source`, `translate_crate` (two-pass crate-local `macro_rules!` collection, `mod.slime`-preserving filename escaping, valid `[lib]`/`[[bin]]` `slime.toml` generation, `trusted = true` iff obligations exist) |
| `src/comments.rs` | UTF-8 comment scanner preserving `//!`, `///`, `//`, `/* */` and trailing line comments (handles raw/byte/c strings, escapes, char/lifetime quotes) aligned via `proc_macro2` `span-locations` |
| `src/keywords.rs` | Escaping for all 36 reserved keywords from `slime-syntax/src/token.rs` (`assert`, `capability`, `defer`, `errdefer`, `take`, `test`, `uses`, `with`, etc.) and `MigrateDiag` codes |
| `src/types.rs` | Rust `syn::Type`/`Path`/`Generics`/`where` mapping (`Vec`, `Option`, `Result`, `Box`, `Map`, `Set`, `String`, `str`, `[T]`, `[T; N]`, `Ptr`/`MutPtr`, `dyn`, bare `Some`/`None`/`Ok`/`Err`, `strip_generic_args` for expr-position `Self`/`QSelf`, `translate_type_path` for `impl Trait<T> for U`) |
| `src/lifetimes.rs` | Rust named-lifetime and elision rules -> Slime `from a, b` return clauses, `view struct` detection, parameter mode classification (`self`/`mut self`/`take self`/`mut`/`take`) |
| `src/macros.rs` | Nested-repetition declarative `macro_rules!` expander (bounded depth 16, token budget 200k) + lowering for `format!`, `println!`, `print!`, `eprintln!`, `eprint!`, `vec!`, `assert*!`, `debug_assert*!`, `matches!`, `dbg!`, `concat!`, `stringify!`, `write!`, `writeln!`, `panic!`/`unreachable!`/`todo!`/`unimplemented!`, `cfg!`, `include_str!`/`env!`/`asm!` |
| `src/safety.rs` | `unsafe` block / `unsafe fn` / `unsafe impl` / `unsafe trait` / `static mut` / `extern "C"` analyzer emitting `@slime-obligation(id="...", kind="...", expr="...", witness="")` comments matching `slime verify`'s L13 vocabulary (`provenance`, `init`, `pinning`, `inline_asm`, `ffi_boundary`) with honest empty `witness=""` so unaudited translated `unsafe` reports `unproven`, never `proven` or `failed` |
| `src/emit.rs`, `src/emit_expr.rs`, `src/emit_item.rs` | Readable 4-space-indented Slime Edition 0.5 emitter: braces escaped (`{{`/`}}`), bitwise `!` vs logical `!`, numeric `as T` and `T::from(x)` -> `.to_T()`, by-value `mut x: T` shadowed locally (`let mut x = x`), closure assignments wrapped in `{ ... }`, chained tuple indexing `(pair.0).0`, trailing-dot floats `0.` -> `0.0`, tuple-struct `..` -> `_`, anonymous `const _` named `_const_assert_N`, `Copy` -> `@copy`, safe `@derive(Clone, PartialEq)` (deferred honestly on `Box`/`Map`/`Set`/`Rc`/`Arc`/raw-ptr/recursive types to avoid `E0208`), `Default` -> plain `impl`, `#[test]` -> `test "..."`, `use Trait as _;` & Rust std/core/alloc trait imports omitted cleanly |
| `src/verify.rs` | `check_with_slime` (`slime check --json`, `slime verify --json`, `slime test --no-record`) and `compare_executables` (byte-exact stdout/exit parity + median runtime comparison against 5% target) |
| `src/json.rs`, `src/main.rs` | Zero-dependency JSON writer and `slime-migrate {file,crate,batch,verify}` CLI |

## Failing and Passing Controls & Regression Suite

13/13 tests pass on both macOS ARM64 and Linux x86-64 (`cargo test --locked -p slime-migrate`):
- `z01_translate_unit` (**10/10**): comments + names, lifetimes -> `from` & `view struct`, nested `macro_rules!` expansion (`impl_shift!` generating `Span` and `RangePair` `Relocate`-style impls), derives (`Point` `@copy @derive(Clone, PartialEq)` + `Default` impl; recursive `Box<Expr>` deferred with `M_DERIVE_UNSUPPORTED`), `unsafe` + `extern "C"` -> `trusted` obligations, std macros/casts/keywords/`Option::Some`/`Result::Ok`, regressions for generic `Self`, `QSelf`, closure assignment bodies, item-position macros, `as _`, by-value `mut`, trailing-dot floats, chained tuple indices, tuple-struct `..`, and anonymous `const _`.
- **Failing controls:** `failing_control_rejects_broken_rust_syntax` (syntax error rejected with exact file message) and `failing_control_flags_inline_asm_and_unexpanded_macros` (`uses_trusted = true`, `clean_prod_fn_count() = 0`, `M_MACRO_UNEXPANDED` + `M_INLINE_ASM`).
- `z01_differential_parity` (**3/3**):
  - `passing_control_math_crate_translates_unedited_and_passes_slime_tests_and_parity`: `cargo test --offline` passes, `slime-migrate` translates with 0 edits (`3/3` clean prod fns, `2/2` tests), `slime check` exits 0 with 0 diagnostics, `slime test` passes **2/2**, and `rustc -O` vs `slime build --release` match stdout byte-for-byte.
  - `trusted_package_emits_slime_verify_compatible_obligations`: `slime.toml` sets `trusted = true` and `slime verify --json` parses every `@slime-obligation(...)` with zero `"failed"` entries (honestly `unproven`).
  - `module_filename_escaping_keeps_mod_slime_and_escapes_keyword_modules`: `src/sub/mod.rs` stays `src/sub/mod.slime` while `src/sub/capability.rs` escapes to `src/sub/capability_.slime`.

## Real Defects Caught & Fixed During Development

1. `types.rs`: `translate_expr_path` stripped standalone `self` in `self.field` -> fixed with `segs.len() > 1`.
2. `types.rs`: `Option::Some(x)` / `Result::Ok(x)` in patterns stayed qualified -> extended prefix check to bare type qualifiers (`Option`, `Result`, `HashMap`, `BTreeMap`, `HashSet`, `BTreeSet`, `IndexMap`, `IndexSet`).
3. `macros.rs`: nested `macro_rules!` repetitions dropped inner capture lists -> replaced flat `Vec<Vec<TokenTree>>` with recursive per-iteration `Bindings` scopes.
4. `lib.rs`: emitted forbidden `[build]` table in `slime.toml` (`E0201`) -> emitted `[lib]` / `[[bin]]`.
5. `safety.rs`: emitted non-L13 obligation kinds (`unsafe_fn`, `pointer_deref`) causing `slime verify` `failed` -> mapped onto L13's valid kinds (`provenance`, `init`, `pinning`, `inline_asm`, `ffi_boundary`) with empty `witness=""`.
6. `emit_item.rs` / `types.rs`: `impl Trait<T> for U` emitted expression turbofish `.<T>` -> switched to `translate_type_path`; `Self` and `QSelf` in expr position emitted generic args (`GrowingHashmapChar<ValueType> { ... }`, `ArrayVec<T, CAP>.new()`) -> stripped via `strip_generic_args`.
7. `emit_item.rs`: Rust by-value `mut x: T` emitted Slime `mut x: T` (mutable borrow!) -> emits value param `x: T` + local `let mut x = x`.
8. `emit_expr.rs`: closure assignment body (`|v| total = ...`), item-position macro fallback trailing `()`, trailing-dot floats (`0.`), chained tuple indices (`pair.0.0`), tuple-struct `..`, anonymous `const _`, and `mod.rs` -> `mod_.slime` filename escaping all fixed at root cause.

## Apples-to-Apples Comparison vs E09 (`crates/slime-syntax`)

| Metric | E09 baseline (`translate.py`) | Z01 (`slime-migrate` at `8bc53aa9`) |
| --- | --- | --- |
| Files parsed by `slime-migrate` | 9 source files | **51 / 51** files (**0** parse errors) |
| Single-file Slime `E01xx` parse errors | `166` across 9 files (`relocate.rs` unparseable) | **0** across all 39 `src/**/*.slime` files (`relocate.slime` parses cleanly) |
| Declarative `macro_rules!` (`fields!`, `variants!`) | 0 / 55 generated impls emitted | **2 / 2** macro invocations expanded into plain `impl Relocate` code |
| Comments preserved | not tracked | **951 / 951 (100%)** |
| Translator M-clean prod functions (0 `M_*` flags) | 28 / 305 (9.18%) in checking subset | **301 / 319 (94.36%)** (translator-flag clean; NOT yet full `slime check` pass) |
| Whole-package `slime check` diagnostics (Linux) | partial hand-repaired subset only | **3 diagnostics** (`2x E0202` missing `slime_diagnostics`, `1x E0212` `crate -> format -> crate` cycle; **0** `E01xx` or `E0203`) |

## Corpus Results (`SLIME-26` and `OPEN-100`, macOS ARM64)

Full per-crate records (zero local paths): [`slime26_summary.json`](slime26_summary.json) and [`open100_summary.json`](open100_summary.json).

| Corpus | Crates | `.rs` files | Rust LOC | Slime LOC | Parse err (`syn`) | Single-file Slime `ZERO E01xx` | M-clean prod fns (0 `M_*` flags) | M-clean test fns | `macro_rules!` expanded | Comments kept | Trusted crates / obligations | Whole-pkg `slime check` OK |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Slime compiler (`SLIME-26`)** | 26 | 1,278 | 627,021 | 401,412 | **0** | **1,199 / 1,278 (93.82%)** | 7,383 / 9,574 (**77.12%**) | 3,882 / 4,808 | 37 | **22,107 / 22,107 (100%)** | 2 / 115 | **0 / 26** |
| **100 permissive open crates (`OPEN-100`)** | 100 | 1,253 | 371,794 | 352,102 | **0** | **1,078 / 1,253 (86.03%)** | 12,066 / 17,922 (**67.33%**) | 5,688 / 8,311 | 4,383 | **87,139 / 87,139 (100%)** | 66 / 3,226 | **0 / 100** |

Top `M_*` diagnostic drivers (why functions still require review/edits):
- `SLIME-26`: `M_DEREF` (6,023), `M_MACRO_UNEXPANDED` (951), `M_STRUCT_UPDATE` (609), `M_RAW_PTR` (483), `M_IMPL_TRAIT` (462), `M_DERIVE_UNSUPPORTED` (353), `M_SHARED_PTR` (211), `M_CFG_MACRO` (145), `M_DYN_TRAIT` (143), `M_UNSAFE` (85).
- `OPEN-100`: `M_DEREF` (6,183), `M_MACRO_UNEXPANDED` (3,001), `M_UNSAFE` (2,709), `M_QUALIFIED_PATH` (1,894), `M_RAW_PTR` (921), `M_SHOULD_PANIC` (807), `M_CAST` (640), `M_IMPL_TRAIT` (563), `M_ASYNC` (312), `M_DYN_TRAIT` (306).

Note: `OPEN-100` crates were selected from the local offline Cargo registry cache filtering strictly on permissive `Cargo.toml` licenses (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `CC0-1.0`, `Unlicense`, `0BSD`, `BSL-1.0`, `Unicode-3.0`, `LLVM-exception`).

Whole-package `slime check` blockers (beyond `E01xx`): cyclic parent/child module imports (`E0212`), cross-crate Rust dependencies (`E0202`), missing Rust std/core traits (`Display`, `Error`, `IntoIterator`, `AddAssign`, `RemAssign`, `MulAssign`, `From`, `BitAnd`, `BitOr`, `Default` -> `E0211`), and recursive/Box/Map/Set derives (`E0208`).

## Differential Output Parity & Speed (`rustc -O` vs `slime build --release`, 7-run median)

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

- **macOS ARM64 (`4d2f9165` + Z01):** `slime-migrate` **13/13** (`z01_translate_unit` **10/10**, `z01_differential_parity` **3/3**); `cargo clippy --locked --workspace --all-targets -- -D warnings` **0 warnings**; `check_docs_codeblocks.sh` **95/95** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`); `swarm.py verify` clean; `git diff --check` clean.
- **Linux x86-64 (`bx_x5b5dwet`, deleted):** `cargo build --locked -p slime-cli -p slime-migrate` OK; `cargo test --locked -p slime-migrate` **13/13**; `cargo clippy --locked -p slime-migrate --all-targets -- -D warnings` **0 warnings**; `slime-migrate crate crates/slime-syntax --check-with ./target/debug/slime --no-run-tests` -> **301/319 M-clean (94.36%)**, **951/951 comments**, **3 diagnostics** (`2x E0202`, `1x E0212`); 3/3 native differential parity outputs identical.
- **Compiler/app size & perf impact:** `slime-migrate` is a standalone workspace crate with zero edges from `slime-cli` or any compiler/runtime crate; `slime` binary size and guarded app binaries/caches are unaffected (`0.000%` delta by construction).

## Honest Missed Targets / Open Gaps (for owner decision via `--missed`)

Consistent with `E09`'s fallback finding and `AGENTS.md`'s no-nerfs rule, Z01 keeps its original target bar intact and records these misses honestly:
1. **Whole-crate unedited `slime check` & tests pass rate:** **0 / 26** Slime compiler crates and **0 / 100** open crates pass full whole-package `slime check` (and therefore not all translated crate tests run/pass) without manual glue or missing Slime language/stdlib features (`E0212` cyclic parent/child modules, `E0202` external crate deps, `E0211` missing Rust std/core traits such as `Display`/`Error`/`IntoIterator`/`AddAssign`/`From`/`Default`, `E0208` recursive `Box`/collection derives, proc-macros, `async`/`await`, `unsafe` raw pointers, `should_panic`).
2. **90% unedited function target:** translator-flag clean (0 `M_*` diagnostics) is **77.12%** on `SLIME-26` (`7,383 / 9,574`, single-file parse-clean `93.82%`) and **67.33%** on `OPEN-100` (`12,066 / 17,922`, single-file parse-clean `86.03%`). Single-file `slime-syntax` itself reaches `39/39` zero `E01xx` parse errors and `301/319` (`94.36%`) M-clean, showing huge progress over E09 (`166` parse errors, `28/305 = 9.18%`), while full semantic typechecking remains below 90%.
3. **Speed within 5%:** met on `fib_iter` (macOS `-15.80%`, Linux `-2.22%`) and macOS `wrap_mix` (`+0.31%`), missed on Linux `wrap_mix` (`+10.42%`) and checked-arithmetic `collatz` (macOS `+33.31%`, Linux `+75.70%`).
4. **Windows / Linux ARM64:** not yet run on those hosts.
5. **Recommended path (unchanged from E09 + P05):** keep using `P05` safe borrowed FFI wrappers for existing Rust crates while moving greenfield modules and clean leaf Rust modules via `slime-migrate`.
