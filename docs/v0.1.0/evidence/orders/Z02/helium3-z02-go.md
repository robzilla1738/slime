# Z02 Wave 3 Go (`open20_go` and Go 1.27.5 stdlib) Evidence

- **Branch:** `v0.1.0/fix/helium3-z02-go`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Machine / OS:** macOS 27.3.1, `arm64`
- **Tool versions:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `go version go1.27.5 darwin/arm64`, Node `v26.15.1`, Python `3.15.3`, shared release `slime 0.0.10` built from `1ced6694` (sha256 `f554c1480d5eb247dea6b29fe28fae269f846de8eba7c0020e2de86373771405`)
- **External corpus cache (outside git):** `.slime-local/cache/open20/go/` — all 20 pinned Go repos from `docs/v0.1.0/evidence/orders/Z02/open20_manifest.json` at their exact manifest SHAs.
- **Owned files changed:**
  - `crates/slime-port/src/go/{ast.rs,lex.rs,parse.rs,mod.rs,emit.rs}`
  - `crates/slime-port/src/go/emit/{go_any.rs,library.rs,loop_cb.rs}`
  - `crates/slime-port/tests/z02_helium3_go_open20.rs`
  - `docs/v0.1.0/evidence/orders/Z02/{open20_go_summary.json,helium3-z02-go.md}`

## Summary Results

| Corpus | Baseline (prior `open20_go_summary.json`) | Baseline (`1ced6694`) | Final |
| --- | --- | --- | --- |
| **Open-20 Go** (20 repos, 259 files) | `35` parse errors, `971/1,559 (62.28%)`, tests `458/762` | `19` parse errors, `1,057/1,840 (57.45%)` | **`0/259` parse errors, `2,069/2,434 (85.00%)` (`85.004%`), tests `953/1,099`** |
| **Go 1.27.5 Stdlib 20** (121 files, skipping `//go:build ignore` generators) | — | `21` parse errors, `552/687 (80.35%)` (17/20 before ignore filter); `0` pe, `1,326/1,549 (85.60%)` after parser fixes | **`0/121` parse errors, `1,447/1,549 (93.42%)`** |

`open20_go` improved by **+1,012 clean production functions (`1.96×`)** relative to `1ced6694` and cleared all **35 -> 0** parse errors across all 259 files with zero weakened diagnostics.

## Final Open-20 Go Per-Package Table

| Package | Files | Parse Errors | Clean / Total Prod | Clean % | Remaining Dirty Prod by Diag |
| --- | ---: | ---: | ---: | ---: | --- |
| `errors` | 10 | 0 | 50 / 61 | 81.97% | `M_GO_CLOSURE`: 1, `M_GO_MULTI_RESULT`: 5, `M_GO_TYPE_ASSERT`: 2, `M_GO_VARIADIC`: 3 |
| `xxhash` (`v2`) | 12 | 0 | 43 / 47 | 91.49% | `M_GO_DEREF`: 2, `M_GO_MULTI_RESULT`: 2, `M_GO_UNSAFE`: 2 |
| `match_` | 2 | 0 | 13 / 13 | 100.00% | none |
| `pretty` | 2 | 0 | 35 / 38 | 92.11% | `M_GO_DEREF`: 1, `M_GO_INTERFACE`: 1, `M_GO_MULTI_RESULT`: 1 |
| `gjson` | 2 | 0 | 106 / 129 | 82.17% | `M_GO_CLOSURE`: 10, `M_GO_DEREF`: 5, `M_GO_GOTO`: 6, `M_GO_MULTI_RESULT`: 2, `M_GO_UNSAFE`: 4 |
| `xid` | 11 | 0 | 39 / 44 | 88.64% | `M_GO_MULTI_RESULT`: 5, `M_GO_UNSAFE`: 1 |
| `godotenv` | 5 | 0 | 26 / 29 | 89.66% | `M_GO_MULTI_RESULT`: 3 |
| `envconfig` | 8 | 0 | 17 / 26 | 65.38% | `M_GO_ASSIGN_PLACE`: 4, `M_GO_CLOSURE`: 4, `M_GO_DEREF`: 4, `M_GO_INTERFACE`: 1, `M_GO_MULTI_RESULT`: 4, `M_GO_TYPE_ASSERT`: 4 |
| `uuid` | 23 | 0 | 98 / 105 | 93.33% | `M_GO_DEREF`: 1, `M_GO_MULTI_RESULT`: 6, `M_GO_UNSAFE`: 1 |
| `color` | 4 | 0 | 28 / 83 | 33.73% | `M_GO_CLOSURE`: 9, `M_GO_DEREF`: 1, `M_GO_MULTI_RESULT`: 3, `M_GO_VARIADIC`: 44 |
| `mapstructure` | 8 | 0 | 52 / 75 | 69.33% | `M_GO_ARRAY_LENGTH`: 1, `M_GO_CLOSURE`: 6, `M_GO_INTERFACE`: 15, `M_GO_MULTI_RESULT`: 4, `M_GO_TYPE_ASSERT`: 1 |
| `go_spew` | 17 | 0 | 90 / 128 | 70.31% | `M_GO_DEREF`: 3, `M_GO_MULTI_RESULT`: 3, `M_GO_TYPE_SWITCH`: 1, `M_GO_UNSAFE`: 5, `M_GO_VARIADIC`: 27 |
| `objx` | 24 | 0 | 283 / 313 | 90.42% | `M_GO_MULTI_RESULT`: 3, `M_GO_TYPE_ASSERT`: 1, `M_GO_VARIADIC`: 26 |
| `cast` | 22 | 0 | 113 / 124 | 91.13% | `M_GO_CLOSURE`: 1, `M_GO_DEREF`: 1, `M_GO_MULTI_RESULT`: 6, `M_GO_TYPE_SWITCH`: 4, `M_GO_UNSAFE`: 1 |
| `participle` (`v2`) | 82 | 0 | 366 / 432 | 84.72% | `M_GO_CLOSURE`: 10, `M_GO_DEREF`: 20, `M_GO_GOTO`: 1, `M_GO_MULTI_RESULT`: 26, `M_GO_TYPE_ASSERT`: 12, `M_GO_VARIADIC`: 3 |
| `go_isatty` | 10 | 0 | 9 / 16 | 56.25% | `M_GO_DEREF`: 1, `M_GO_MULTI_RESULT`: 7, `M_GO_UNSAFE`: 3 |
| `ulid` (`v2`) | 3 | 0 | 57 / 62 | 91.94% | `M_GO_DEREF`: 1, `M_GO_MULTI_RESULT`: 3, `M_GO_TYPE_ASSERT`: 1, `M_GO_TYPE_SWITCH`: 1 |
| `buntdb` | 2 | 0 | 131 / 144 | 90.97% | `M_GO_CLOSURE`: 8, `M_GO_GOROUTINE`: 1, `M_GO_MULTI_RESULT`: 8 |
| `sjson` | 2 | 0 | 24 / 31 | 77.42% | `M_GO_CLOSURE`: 1, `M_GO_DEREF`: 4, `M_GO_GOTO`: 1, `M_GO_MULTI_RESULT`: 3, `M_GO_UNSAFE`: 4 |
| `btree` (`v2`) | 10 | 0 | 489 / 534 | 91.57% | `M_GO_CLOSURE`: 3, `M_GO_DEREF`: 19, `M_GO_GOTO`: 3, `M_GO_MULTI_RESULT`: 4, `M_GO_UNSAFE`: 30 |

**Aggregate `diag_counts`:** `M_GO_ARRAY_LENGTH`: 2, `M_GO_ASSIGN_PLACE`: 4, `M_GO_CHAN`: 6, `M_GO_CLOSURE`: 154, `M_GO_DEREF`: 175, `M_GO_GOROUTINE`: 9, `M_GO_GOTO`: 38, `M_GO_INTERFACE`: 20, `M_GO_KEYED_ARRAY`: 1, `M_GO_MULTI_RESULT`: 307, `M_GO_SELECT`: 3, `M_GO_TYPE_ASSERT`: 34, `M_GO_TYPE_SWITCH`: 6, `M_GO_UNSAFE`: 98, `M_GO_VARIADIC`: 103, `M_GO_VAR_GLOBAL`: 138.

**Aggregate `dirty_prod_by_diag`:** `M_GO_ARRAY_LENGTH`: 1, `M_GO_ASSIGN_PLACE`: 4, `M_GO_CLOSURE`: 53, `M_GO_DEREF`: 63, `M_GO_GOROUTINE`: 1, `M_GO_GOTO`: 11, `M_GO_INTERFACE`: 17, `M_GO_MULTI_RESULT`: 98, `M_GO_TYPE_ASSERT`: 21, `M_GO_TYPE_SWITCH`: 6, `M_GO_UNSAFE`: 51, `M_GO_VARIADIC`: 103.

## Final Go 1.27.5 Stdlib 20-Package Table

| Package | Files | Parse Errors | Clean / Total Prod | Clean % |
| --- | ---: | ---: | ---: | ---: |
| `cmp` | 2 | 0 | 8 / 8 | 100.00% |
| `errors` | 7 | 0 | 32 / 46 | 69.57% |
| `path` | 5 | 0 | 22 / 24 | 91.67% |
| `hash/fnv` | 2 | 0 | 71 / 73 | 97.26% |
| `hash/adler32` | 2 | 0 | 15 / 15 | 100.00% |
| `hash/crc32` | 11 | 0 | 75 / 78 | 96.15% |
| `hash/crc64` | 2 | 0 | 21 / 21 | 100.00% |
| `encoding/hex` | 3 | 0 | 22 / 28 | 78.57% |
| `encoding/base64` | 3 | 0 | 29 / 38 | 76.32% |
| `encoding/base32` | 3 | 0 | 26 / 33 | 78.79% |
| `container/ring` | 3 | 0 | 19 / 20 | 95.00% |
| `container/heap` | 4 | 0 | 26 / 27 | 96.30% |
| `container/list` | 3 | 0 | 27 / 27 | 100.00% |
| `slices` | 10 | 0 | 142 / 147 | 96.60% |
| `maps` | 5 | 0 | 23 / 25 | 92.00% |
| `strings` | 18 | 0 | 262 / 276 | 94.93% |
| `bytes` | 12 | 0 | 269 / 285 | 94.39% |
| `sort` | 15 | 0 | 169 / 170 | 99.41% |
| `math/bits` | 8 | 0 | 120 / 134 | 89.55% |
| `unicode/utf8` | 3 | 0 | 69 / 74 | 93.24% |
| **Total** | **121** | **0** | **1,447 / 1,549** | **93.42%** |

## Key Engineering Changes

1. **Lexer & parser (`lex.rs`, `ast.rs`, `parse.rs`):**
   - `TokKind::ByteStr` / `Expr::ByteStr` for non-UTF-8 Go byte strings (e.g. `"\xff\x00\x80A"` -> `Vec<u8>`), hex float literals (`0x1.8p3`, converted to exact decimal `f64` for Slime), full Go rune escapes (`\a..\v`, `\x`, `\u`, `\U`, octal).
   - Multi-name `const a, b = x, y`, embedded qualified/generic struct fields, `Stmt::Type` local type declarations (with struct field registration), `switch init; x := y.(type)` parsing, generic call/type-arg parsing (`func(...)`, `chan`, `Table[struct{}]`, `(*chan int)(nil)`, `(Name[T1, T2])(expr)`), `new(T)`, map literal elided nested keys.
2. **Closed-world `any`/`interface{}` lowering (`emit/go_any.rs`):**
   - Maps concrete `any`/`interface{}` assertions (including comma-ok and `x.(any)` non-nil check) and concrete type switches (single, multi-type, generic `case T:`, `complex64`/`complex128`, `map[any]any`, `html/template` string types, same/cross-pkg concrete types) to tagged `pub enum _GoAny`.
   - Emits `pub enum _GoAny` whenever `_GoAny` appears as a parameter/closure type, even without a type assertion/switch in the same file.
   - Keeps `interface{}`, `reflect.*`, `chan`, and non-closed interfaces honestly flagged (`M_GO_TYPE_SWITCH`, `M_GO_TYPE_ASSERT`, `M_GO_INTERFACE`, `M_GO_VARIADIC`).
3. **Cross-package signatures & embedded method promotion (`mod.rs`, `emit.rs`):**
   - `PkgSigs` shares `fn_ret_types`, `result_fns`, `method_ret_types`, `method_ret_types_multi`, `method_result_fns` (for both methods and concrete interfaces), `known_types`, `known_vars`, and `struct_embeds` across sibling packages in the same Go module.
   - Unwraps `Expr::Index(base, _, _)` generic call syntax in `infer_expr_type` as well as `emit_parallel`; checks `imported_pkg_sigs` before `self.pkg_name` (fixing `*_test.go` external packages).
   - Second-pass inference for package-level `var` initializers (e.g. `var parser = pkg.MustBuild[G]()`), skipping `byte_arrays` so read-only byte tables are not confused with typed globals.
   - `Expr::Unary("&", ...)` type inference and transitive `embedded_types` method/field promotion (including across packages via `PkgSigs.struct_embeds`).
4. **Pointers, globals, loop callbacks, closures, and control flow (`emit.rs`, `emit/go_any.rs`, `emit/loop_cb.rs`):**
   - `safe_value_ptrs`: non-nil, non-rebound, non-escaping pointer params/receivers and fresh non-aliased locals (`new(T)`, `&T{...}`), fixed so zero-param functions still run fresh-local analysis.
   - `nullable_ptr_params`: sound `Option<T>` lowering (`.is_some()`, `.is_none()`, `.unwrap()`, `Some(...)`/`None` at call sites) for read-only nullable pointer params and methods; fixed `scan_nullable_expr` so struct literal field names (`index{ opts: sopts }`) are not treated as reads of parameter `opts`. Reverted an earlier flow-sensitive `nil_check_guard` bypass caught failing `E0301` in live testing.
   - `read_only_globals` and read-only `byte_arrays` element indexing (`dec[i]` -> `_go_array_dec()[i]` as `u8`, keeping escaping global arrays honestly flagged `M_GO_VAR_GLOBAL`).
   - `emit/loop_cb.rs`: synchronous same-package `for range` callback method inlining (`return true` -> `continue`, `return false` -> `break`, refusing nested-loop or non-literal-bool returns).
   - Keyed array/slice literals with constant int/rune keys, error/multi-return closures, named-error bare `return` upgraded to `Result<T, String>` / `Option<String>` (fixing Slime `E0409` dangling local `str` views), tagless `switch` empty `fallthrough`-only case merging (`||`), parallel `Map`/`Selector` assignment, per-case `switch` scope push/pop, non-deref fallback for failed type switches, `_ = expr` -> `let _ = expr`, `[]byte(s)` -> `_go_copy_bytes(...)`, non-`@copy` structs with heap/view/fn fields, and `usize` -> `i64` coercion for local `fn(...)` callbacks.
   - `emit/library.rs`: `strings.{Cut,CutPrefix,CutSuffix}`, `bytes.{Equal,Cut,CutPrefix,CutSuffix}` (with `from s` return-view clauses), `strconv.{ParseBool,ParseInt,ParseUint,ParseFloat,Unquote}` (with `.to_f64()`, `NaN`/`Inf`/`-Inf`, and overflow bounds), `math/bits.{Add32,Add64,Add,Sub32,Sub64,Sub,Mul32,Mul64,Mul}`.

## Verification Commands and Results

```sh
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
# Finished cleanly: 0 warnings, 0 errors

SLIME_BIN="$SHARED_SLIME" cargo test --locked --offline -p slime-port --test z02_helium3_go_open20 -- --nocapture
# test result: ok. 9 passed; 0 failed

SLIME_BIN="$SHARED_SLIME" cargo test --locked --offline -p slime-port --test z02_linked_packages -- --skip blood_
# test result: ok. 22 passed; 0 failed

SLIME_BIN="$SHARED_SLIME" cargo test --locked --offline -p slime-port \
  --test z02_corpus20_parity \
  --test z02_go_parallel \
  --test z02_c_go_ts_parity \
  --test z02_helium_cgo_ts_parity \
  --test z02_helium2_cgo_ts_parity \
  --test z02_review_delta_cgo_ts_adversarial \
  --test z02_failing_controls \
  --test z02_review_birch_w4c_adversarial \
  --test z02_review_helium_cgo_ts \
  --test z02_w4c_multilang_parity \
  -- --skip blood_
# z02_c_go_ts_parity: 3 passed; 0 failed
# z02_corpus20_parity: 3 passed; 0 failed (VM/JIT/Native/Wasm32 parity)
# z02_failing_controls: 5 passed; 0 failed (1 filtered: blood_)
# z02_go_parallel: 2 passed; 0 failed
# z02_helium2_cgo_ts_parity: 5 passed; 0 failed
# z02_helium_cgo_ts_parity: 6 passed; 0 failed
# z02_review_birch_w4c_adversarial: 3 passed; 0 failed (1 filtered: blood_)
# z02_review_delta_cgo_ts_adversarial: 12 passed; 0 failed
# z02_review_helium_cgo_ts: 8 passed; 0 failed
# z02_w4c_multilang_parity: 3 passed; 0 failed (1 filtered: blood_)
# Total across all 12 test binaries: 81 passed; 0 failed
```

### Live `slime check` / `slime test` on Real Open-20 Go Packages

- **`tidwall/match` (unedited):** `13/13 (100.00%)`, `slime check` `0` errors.
  - `go test -count=1 .`: `10/10` pass (`0.649s`).
  - `slime test --backend jit --allow-clock --offline`: **`9/10` pass** (`TestMatch`, `TestWildcardMatch`, `TestRandomInput`, `TestAllowable`, `TestIsPattern`, `TestLotsaStars`, `TestLimit`, `TestSuffix`, `TestNoCase`). `TestMaxDepth` passes functional correctness (`m == false`) and fails only its `elapsed > time.Second` wall-clock assertion (`3483.63 ms` in unoptimized JIT).
  - `slime test --backend vm --allow-clock --offline`: **`8/10` pass** (`TestRandomInput` and `TestMaxDepth` hit the default VM step limit).
- **Other Open-20 `slime check` diagnostic counts after codegen fixes (not yet runnable end-to-end):**
  - `xxhash`: `21 -> 2` errors (only 2 `unsafe.Pointer(sliceHeader ...)` lines in `xxhash_unsafe.go`).
  - `errors`: `49 -> 1` error (`Vec<Frame>(self)`).
  - `pretty`: `37 -> 3` errors (local `@copy` struct and `pub const example1: Vec<u8> = _go_copy_bytes(...)`).
  - `godotenv`: `24 -> 15`, `envconfig`: `12 -> 9`, `cast`: `59 -> 48`, `mapstructure`: `39 -> 13`.

## Remaining Honest Gaps & Known Limitations

- **Honest unlowered Go features:** `...interface{}` / `...any` variadics (`103` dirty prod fns, heavily concentrated in `color` 44, `go_spew` 27, `objx` 26), `unsafe` (`51`), `reflect`/open interfaces (`17`), non-inlined mutating/stored closures (`53`, e.g. `gjson.Result.ForEach`, `buntdb.Update`/`View`, `color` variadic func factories), unresolved external/stdlib multi-result calls (`98`, e.g. `os.Open`, `os.ReadFile`, `json.Marshal`, `time.Parse`, `syscall.*`, `slices.BinarySearchFunc`), unlowered nullable/aliased derefs (`63`), `goto` (`11`), open type assertions/switches (`21`/`6`), `M_GO_ASSIGN_PLACE` (`4`), `M_GO_GOROUTINE` (`1`), `M_GO_CHAN`/`M_GO_SELECT`.
- **Whole-package `slime check`:** Only `tidwall/match` among the 20 Open-20 packages passes `slime check` cleanly today; other packages still hit unimplemented Go stdlib APIs (`os`, `io`, `net`, `encoding/json`, `regexp`, `reflect`, `syscall`, `text/template`), `unsafe`, or remaining Go-to-Slime syntax mismatches (e.g. `Vec<T>(x)` slice conversions, map/slice literals in consts or struct/map values).
- **Two known edge details:**
  1. `string([]byte)` preserves raw bytes as `Vec<u8>` (so `println` prints `[97, 98]` rather than UTF-8 text when `unicode/utf8` is not imported).
  2. When a caller like `uuid/version6.go:NewV6WithTime(customTime *time.Time)` forwards an un-lowered nullable pointer param directly to a lowered `Option<T>` callee like `getTime(customTime)`, `render_call` wraps it in `Some(customTime)`; transitive `Option<T>` forwarding is left for a follow-up.
