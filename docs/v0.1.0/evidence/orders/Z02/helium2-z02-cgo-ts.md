# Z02 Helium-2 — C, Go & TypeScript Migration Completeness

- **Branch:** `v0.1.0/fix/helium2-z02-cgo-ts`
- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Ownership:** `crates/slime-port/src/{c,go,ts}/`, C/Go/TS tests under `crates/slime-port/tests/`, and this evidence file (`crates/slime-port/src/blood/` and `open20_{c,go,ts}_summary.json` untouched).
- **Host / Toolchain:**
  - `Darwin arm64` (`RELEASE_ARM64_T6050`, kernel `27.3.0`)
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `Homebrew clang version 23.1.8`
  - `go version go1.27.5 darwin/arm64`
  - `node v26.15.1`
  - `Python 3.15.3`
  - Shared release binary: `.slime-local/shared-64783de0/slime` (`64783de0`)

## Summary of Results

| Suite | Result | Clean Unedited Functions | Runtime Parity |
| --- | --- | --- | --- |
| 20-module C11 corpus (`tests/corpus20/c/`) | PASS | **54/54 (100.00%)** | 100% vs `clang -std=c11 -O2` across VM, JIT, Native, Wasm32 |
| 20-module Go corpus (`tests/corpus20/go/`) | PASS | **55/55 (100.00%)** | 100% vs `go run` across VM, JIT, Native, Wasm32 |
| 20-module TS corpus (`tests/corpus20/ts/`) | PASS | **52/52 (100.00%)** | 100% vs `node` v26 across VM, JIT, Native, Wasm32 |
| Real unmodified Go 1.27.5 stdlib (20 BSD-3-Clause pkgs) | Measured offline | **619/720 (85.97%)** (53/57 files parsed) | Read-only translation audit |
| `z02_helium2_cgo_ts_parity` | PASS (5/5) | Includes TS `enum` 4-engine check + C negative controls | VM, JIT, Native, Wasm32 vs `clang`/`go`/`node` |
| Existing C/Go/TS suites (11 binaries) | PASS (46/46) | Zero regressions; all negative controls preserved | Included below |
| `z02_linked_packages -- --skip blood_` | PASS (22/22) | Zero regressions | Verified |
| `z02_w4c_multilang_parity -- --skip blood_` | PASS (3/3) | Zero regressions | Verified |
| `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings` | PASS | 0 warnings, 0 errors | Verified |

## TDD Proof & Key Fixes Closed

Before frontend edits, `tests/z02_helium2_cgo_ts_parity.rs` failed `0/4`, isolating real gaps across all three frontends. All fixes keep every existing negative control intact (`M_C_UNION`, `M_C_ALLOC`, `M_C_SIZEOF`, `M_C_ALIAS`, `M_C_PRINTF`, `M_C_GOTO`, `M_C_FALLTHROUGH`, `M_C_RAW_PTR`, `M_C_MUT_GLOBAL`, `M_GO_CHAN`, `M_GO_GOROUTINE`, `M_GO_SELECT`, `M_GO_UNSAFE`, `M_GO_VARIADIC`, `M_GO_CLOSURE`, `M_GO_TYPE_SWITCH`, `M_TS_ASYNC`, `M_TS_ANY`, `M_TS_TRY_CATCH`, `M_TS_REGEX`, `M_TS_THROW`, `M_TS_DYNAMIC`, `M_TS_OPTIONAL_CHAIN`).

### C (`crates/slime-port/src/c/`)
- `ast.rs`, `parse.rs`, `emit.rs`: Typed `typedef` function pointers and callback parameters (`fn(...) -> R`), nested anonymous `struct { ... } field;` hoisted via `pending_items`, local `is_static` tracking (`static const` lowered cleanly; mutable `static` locals kept flagged with `M_C_MUT_GLOBAL`).
- `emit/storage.rs`, `emit.rs`: Arbitrary N-D arrays and initializers (`[[T; M]; N]`), `const char *` vs `const uint8_t *` fix (`ty.base == "char"` maps to `str`; `const uint8_t *` / `const unsigned char *` maps to `[u8]`).
- `emit/process.rs`, `emit.rs`: C11 `<string.h>` (`strlen`, `strncmp`, `memcmp`), `<ctype.h>` (`isdigit..toupper` returning `i32`), `<math.h>` (`abs..fmaxf`), `INT32_C..UINT64_C`, standard constants (`INT8_MAX..SIZE_MAX`, `CHAR_BIT`, `EXIT_SUCCESS`, `EXIT_FAILURE`), `volatile`/`restrict` cast qualifiers in `looks_like_cast`.
- `emit.rs`: Non-empty `switch` fallthrough body duplication while preserving `M_C_FALLTHROUGH`, compound assignments (`/=`, `%=`, `&=`, `|=`, `^=`, `,`), `str[i]` -> `str.as_bytes()[i]`, simple-ident postfix `++`/`--` (preserving `M_C_INC_DEC_EXPR` for non-idents), `arr + off` slice args, `f32`/`f64` -> non-`i32` casts, expanded char escapes (`\"`, `\xXX`, octal).

### Go (`crates/slime-port/src/go/`)
- `ast.rs`, `parse.rs`, `emit.rs`: Type parameters `<T>` on structs/traits/types/functions, generic composite literals `Box[int64]{Value: 42}` (omitting bare `: Box` annotations so Slime infers type arguments), concrete non-empty `interface` declarations emitted as `pub trait` + matching `impl Trait for Type` blocks + generic trait-bound parameters `_GoI{idx}: Trait` (keeping `M_GO_INTERFACE` for empty/dynamic/unparsed interfaces), `GoType::Func` mapped to `fn(...) -> R`.
- `parse.rs`: Full 3-index slice parsing for `s[:hi:max]` (unlocked `slices`, `bytes`, `unicode/utf8`) and function-local `const` / `const ( ... )` blocks (unlocked `slices`, `sort`, `math/bits`).
- `emit/library.rs`, `emit.rs`: `strings.{HasPrefix, HasSuffix, Contains, TrimSpace, ToUpper, Split, Index, Join, TrimPrefix, TrimSuffix}`, `math.{Abs..Hypot}`, `strconv.{Itoa, Atoi}`, `min`/`max`, `append` (multi-arg + spread), `copy`, `make([]T, n)`, `make(map[K]V)`, maps (`m[k]=v`, comma-ok, `for k, v := range m`, `delete`, `clear`).
- `emit.rs`: `defer` lowering with eager argument evaluation routed through `render_call` (so `defer fmt.Println(...)` lowers properly), multi-arg `fmt.Println` / `println` evaluating all arguments before printing and borrowing `String` idents with `.as_str()`, indexed slice parallel assignment stabilization (keeping `M_GO_ASSIGN_PLACE` for indirect/map places), `match_go_err_propagate` accepting any error identifier (not only `err`), `result_fns` lowering with `Some(String.from(_go_err))` to avoid `E0409`, `[T]` -> `Vec<T>` inline copy when passed to `Vec<T>` params, `switch` `fallthrough`, method receiver alias fix, named-return bare `return` in `Result` functions when error slot is unwritten, `int64(f64)` -> `.trunc_i32().wrapping_to_i64()`.

### TypeScript (`crates/slime-port/src/ts/`)
- `ast.rs`, `parse.rs`, `emit/lower.rs`, `emit.rs`, `emit/checked.rs`: Class `extends` flattening + `super(...)` constructor synthesis (`_ts_self`, `in_ctor`), getters (`self` bound to class type inside `impl` methods, mutating method tracking via `fn_mut_params` `.method` key), generics `<T>` (including `take` on returned generic params and generic struct type-arg substitution without `@copy` on generic structs), discriminated unions with leading `|` + `switch`/`if` narrowing + single-variant field fallback `match`.
- `parse.rs`, `emit.rs`: Function-type syntax `(x: number) => number` -> `fn(f64) -> f64`, postfix chains after `new Ctor(...)` (unlocked `apps/lens/web/embed.mts`), `Map<K, V>` / `Set<T>`, `Math.{PI, E, pow, atan2, hypot, tan, asin, acos, atan, exp, log, log2, trunc, sign}`, `**`, `>>>`, `Array` functional chains (`.map`/`.filter`/`.reduce`/`.find`/`.some`/`.every`/`.forEach`/`.includes`/`.indexOf`/`.join`), default/rest parameters, known-shape object & literal array destructuring (preserving `M_TS_DYNAMIC` for unknown shapes), typed `Option<T>` optional chaining (preserving `M_TS_OPTIONAL_CHAIN` otherwise), `finally` -> `defer` (preserving `M_TS_TRY_CATCH`).
- `emit.rs`: Owned `String` fields on interfaces/classes (`@copy` only when all fields are `Copy` and non-generic), `returns_template` extended to `.toUpperCase()`/`.toLowerCase()`/`.repeat()`/`.join()`, `Expr::Unary` type inference so `[-3, 1, ...]` emits `Vec<f64>`, `console.log` multi-arg left-to-right binding with `.as_str()` borrowing on `String` idents/members, `Expr::Index` `.trunc_i32().to_usize()` for `number` indices + `str.as_bytes()[i]` + single-char `u8` comparison, `collect_ts_mut_expr` tracking `arr[i] = ...`.

## Exact 20-Module Runnable Corpora (`tests/corpus20/`)

- **C (20 modules, `54/54` = `100.00%`, 0 diags):** `c01_sorting`, `c02_search`, `c03_bitops`, `c04_checksums`, `c05_matrix`, `c06_callbacks`, `c07_structs`, `c08_switch_fsm`, `c09_math_geom`, `c10_ctype_lexer`, `c11_string_ops`, `c12_prng`, `c13_ringbuf`, `c14_rle`, `c15_varint`, `c16_number_theory`, `c17_base_codec`, `c18_printf_fmt`, `c19_stats`, `c20_protocol`.
- **Go (20 modules, `55/55` = `100.00%`, 0 diags):** `g01_slices`, `g02_maps`, `g03_defer`, `g04_generics`, `g05_errors_named`, `g06_strings`, `g07_math_minmax`, `g08_interfaces`, `g09_closures_range`, `g10_variadic`, `g11_sorting`, `g12_checksums`, `g13_bitops`, `g14_switch_fall`, `g15_swap_multi`, `g16_utf8_strconv`, `g17_iota_enum`, `g18_number_theory`, `g19_parser`, `g20_ring_stats`.
- **TypeScript (20 modules, `52/52` = `100.00%`, 0 diags):** `t01_array_chains`, `t02_classes_inherit`, `t03_discriminated_union`, `t04_generics`, `t05_optchain_nullish`, `t06_destructure_params`, `t07_templates`, `t08_map_set`, `t09_strings`, `t10_math`, `t11_bitwise_pow`, `t12_sorting`, `t13_closures`, `t14_enum_switch`, `t15_fsm_lexer`, `t16_geometry`, `t17_stats`, `t18_number_theory`, `t19_money_format`, `t20_nested_records`.
  - Note: Node v26.15.1 removed `--experimental-transform-types`, so strip-only mode rejects TS `enum` syntax. `t14_enum_switch.ts` executes directly on Node v26 using `const` + stacked `switch` cases, while `ts_enum_and_switch_lower_and_run_4engines` in `z02_helium2_cgo_ts_parity.rs` separately verifies TS `enum Color` lowers to Slime `enum Color` and runs identically across VM/JIT/Native/Wasm32.

## Honest Real-Source Offline Measurements (Read-Only)

### 20 Real BSD-3-Clause Go 1.27.5 Stdlib Packages (`$(go env GOROOT)/src/`)

Measured before/after adding 3-index `s[:hi:max]` slicing and local `const` blocks: **44/57 files parsed, 396/485 (81.65%)** -> **53/57 files parsed, 619/720 (85.97%)**.

| Package | Parsed Files | Clean / Total Fns | % |
| --- | ---: | ---: | ---: |
| `cmp` | 1/1 | 4/4 | 100.0% |
| `errors` | 3/3 | 7/12 | 58.3% |
| `path` | 2/2 | 14/14 | 100.0% |
| `hash/fnv` | 1/1 | 32/64 | 50.0% |
| `hash/adler32` | 1/1 | 6/13 | 46.2% |
| `hash/crc32` | 10/10 | 73/77 | 94.8% |
| `hash/crc64` | 1/1 | 16/19 | 84.2% |
| `encoding/hex` | 0/1 | 0/0 | 0.0% (non-UTF-8 string literal guard) |
| `encoding/base64` | 0/1 | 0/0 | 0.0% (non-UTF-8 string literal guard) |
| `encoding/base32` | 0/1 | 0/0 | 0.0% (non-UTF-8 string literal guard) |
| `container/ring` | 1/1 | 9/9 | 100.0% |
| `container/heap` | 1/1 | 7/7 | 100.0% |
| `container/list` | 1/1 | 23/23 | 100.0% |
| `slices` | 5/5 | 76/81 | 93.8% |
| `maps` | 2/2 | 8/11 | 72.7% |
| `strings` | 8/8 | 100/118 | 84.7% |
| `bytes` | 4/4 | 99/117 | 84.6% |
| `sort` | 6/6 | 68/73 | 93.2% |
| `math/bits` | 5/6 | 57/58 | 98.3% |
| `unicode/utf8` | 1/1 | 20/20 | 100.0% |
| **Total** | **53/57** | **619/720** | **85.97%** |

Top Go stdlib diagnostics (honestly flagged): `M_GO_DEREF` (80), `M_GO_VAR_GLOBAL` (42), `M_GO_MULTI_RESULT` (40), `M_GO_KEYED_ARRAY` (17), `M_GO_UNSAFE` (15), `M_GO_NAMED_RESULT` (14), `M_GO_CLOSURE` (8), `M_GO_TYPE_ASSERT` (7), `M_GO_GOTO` (6), `M_GO_INTERFACE` (3), `M_GO_TYPE_SWITCH` (3), `M_GO_ARRAY_LENGTH` (3).

### Real In-Tree C Runtime Files (`runtime/*/*.c`, excluding `test_*`/`bench_*`, `check-only` untouched)

Baseline offline scan: **8/34 parsed, 49/162 (30.25%)** clean functions. Most parse failures are header-defined `typedef` pointer casts (e.g. `(SlimeHandleEntry *)`), `#ifdef` branches, or syscall/allocator code (`M_C_ARROW`: 270, `M_C_ADDR_OF`: 144, `M_C_RAW_PTR`: 139, `M_C_ALLOC`: 85, `M_C_SIZEOF`: 20, `M_C_MUT_GLOBAL`: 16, `M_C_PRINTF`: 14, `M_C_ARRAY`: 6, `M_C_GOTO`: 4, `M_C_LABEL`: 2, `M_C_INC_DEC_EXPR`: 1).

### Real In-Tree TypeScript Modules

- `apps/lens/web/embed.mts`: now parses cleanly after adding postfix chains on `new` expressions; `0/1` clean (`M_TS_ASYNC`, `M_TS_ASYNC`, `M_TS_THROW` honestly flagged).
- `packages/scene_3d/tests/contracts.mts`: parses cleanly (`0/0`, no diagnostics).

## Verification Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=.slime-local/targets/helium2-z02-cgo-ts
export SLIME_BIN=.slime-local/shared-64783de0/slime

cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port \
  --test z02_c_go_ts_parity \
  --test z02_c_programs \
  --test z02_c_sizeof_and_blood \
  --test z02_failing_controls \
  --test z02_function_caps \
  --test z02_go_parallel \
  --test z02_helium_cgo_ts_parity \
  --test z02_helium2_cgo_ts_parity \
  --test z02_review_birch_adversarial \
  --test z02_review_birch_w4c_adversarial \
  --test z02_review_helium_cgo_ts \
  --test z02_review_spruce_w1j_adversarial \
  --test z02_corpus20_parity \
  -- --nocapture
cargo test --locked --offline -p slime-port --test z02_linked_packages -- --skip blood_
cargo test --locked --offline -p slime-port --test z02_w4c_multilang_parity -- --skip blood_
```

## Honest Open Gaps

- **Round 2 blind review (`origin/v0.1.0/review/helium2-z02-cgo-ts` @ `b2493596`):** Merged verbatim (`z02_review_delta_cgo_ts_adversarial.rs` untouched). Fixed all 5 P0/P1 blockers + 3-index `append` detachment:
  1. C compound assignment on indexed LHS (`arr[i++] &= 3`, `/=`, `%=`, `|=`, `^=`, etc.) stabilizes index temporary `_c_idx_N` once before RMW (`clang` == Slime == `371`).
  2. TS non-empty `switch` fallthrough duplicates subsequent arm bodies up to terminating `break`/`return`/`continue`/`throw` (emits `M_TS_FALLTHROUGH` on conditional `break`; Node == Slime == `30\n20\n99`).
  3. C `(int64_t)`/`(uint64_t)`/`trunc`/`truncf`, Go `int64`/`uint64`/`math.Trunc`, and TS `>>>` (IEEE-754 `ToUint32` mod `2^32`, `NaN`/`±Inf` safe) / `Math.trunc` no longer route through `.trunc_i32()`.
  4. Go `_go_atoi` performs checked signed decimal accumulation (handles `i64::MIN..=i64::MAX`, rejects overflow with `Err`) and `v, err := strconv.Atoi(s)` matches `Result` via `Ok`/`Err` (`42 -1 -1 -1`).
  5. TS `emit_super_ctor` substitutes parent constructor params recursively across all AST expressions (`subst_ts_stmt`/`subst_ts_expr`) while binding temp types in `local_types` (`Child.new(5.0).total()` == Node == `21`).
  6. Go 3-index slices with `cap == hi` (`xs[:a:a]`) copy into an owned `Vec<T>` so `sub = append(sub, 999)` detaches without overwriting `xs[2]` (value-`Vec` trade-off: mutating `sub[0]` before `append` does not alias `xs[0]`).
- **Round 3 blind review fixes (`origin/v0.1.0/review/helium2-z02-cgo-ts` @ `4a3e8d1a`):** Merged via `--no-ff` (`z02_review_delta_cgo_ts_adversarial.rs` untouched, **12/12 PASS**):
  1. C compound assignment unwinds all nested `Expr::Index` layers from root outward (`m[i++][j++] &= 3` stabilizes every index once into `_c_idx_N: usize`; flags `M_C_INC_DEC_EXPR` if root base is non-ident/non-member).
  2. TS `super` constructor substitution uses block-aware `subst_ts_block` (cloning map on block/branch entry and removing newly bound names for subsequent statements in scope).
  3. TS `subst_ts_expr` rewrites identifiers inside `Expr::Template` `TemplatePart::Expr` tokens (skipping quoted strings and `.field` accesses); TS `+` concatenation emits `"{la}{rb}"` with inferred `String` type when either operand is `str`/`String` (fixing `super(who + "!")`).
- The 60 external GitHub repos listed in `open20_manifest.json` are not cached offline; `open20_{c,go,ts}_summary.json` were intentionally left unmodified rather than fabricating results.
- Real `runtime/` C files that rely on header-declared `typedef` pointer casts, `malloc`/`calloc`/`free`, raw pointer arithmetic, `->` ownership, and `goto` remain honestly flagged/unparsed.
- Real Go stdlib `encoding/{hex,base64,base32}` and `math/bits/bits_tables.go` intentionally reject non-UTF-8 Go string literals pending raw-byte literal support.
- Construct-level manual diagnostics (`M_C_UNION`, `M_C_ALLOC`, `M_C_GOTO`, `M_GO_CHAN`, `M_GO_GOROUTINE`, `M_GO_SELECT`, `M_GO_UNSAFE`, `M_GO_TYPE_SWITCH`, `M_TS_ASYNC`, `M_TS_ANY`, `M_TS_TRY_CATCH`, `M_TS_THROW`, `M_TS_REGEX`, `M_TS_DYNAMIC`, `M_TS_OPTIONAL_CHAIN`) are intentionally preserved — zero diagnostic suppression or nerfs.
- `Blood` frontend (`crates/slime-port/src/blood/`) is owned separately by `z02-blood` and was not modified or tested here.
- Node v26 strip-only mode rejects TS `enum`; direct Node parity uses `const` + `switch`, and TS `enum` lowering + 4-engine execution is verified separately in `z02_helium2_cgo_ts_parity`.
