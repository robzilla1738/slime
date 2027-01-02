# Z02 · Move over from Blood, C, Go and TypeScript — Evidence

- **Agent:** `helium-z02`
- **Branch:** `v0.1.0/work/Z02-move-over-from-blood-c-go-and-typescript`
- **Base commit (`origin/v0.1.0/integration`):** `706a95cc2dcc63e234681e77aa4a4ed1f7420807`
- **Scope:** `crates/slime-port/` (standalone library + CLI `slime-port`), `Cargo.toml` (+1 workspace member line), `Cargo.lock` (+7 lines referencing existing `slime-migrate` — zero new third-party dependencies), and `docs/v0.1.0/evidence/orders/Z02/{README.md,open20_manifest.json,open20_blood_summary.json,open20_c_summary.json,open20_go_summary.json,open20_ts_summary.json}`. Zero edits to any compiler crate, runtime, stdlib, `slime-cli`, or `slime-migrate`.
- **Scorecard rows:** `A01`, `A21`, `A42`.
- **No `SLIME_PERF_OVERRIDE` used.** Zero compiler/app binary impact (`0.000%` delta by construction).

## Host and Toolchains

- **macOS ARM64 (`arm64-apple-darwin`):** macOS `27.3.1`, Apple M5 Max (18 cores, 128 GiB RAM)
- **Compilers & runtimes:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew `clang 23.1.8`, `go version go1.27.5 darwin/arm64`, `node v26.15.1`, `Python 3.15.3`, [Blood v0.0.22](https://github.com/anomalyco/blood/releases/tag/v0.0.22) (`ebe937efe9b4639d2767c8978a81a69ca41f9a3b7ffab14624a953df24d551c4`)
- **Measured binaries:**
  - `slime` (debug build in isolated target dir): SHA-256 `9252608a085f6e723cf68df7c3542175366d2a16e71aa50f1d0981677cbe9fda`
  - `slime-port` (debug build): `3,799,840 B`, SHA-256 `e04ae7bd95c9aad45e4868f903dec6f0408357737a4c17ffc1243f4037b63450`

## Deliverable (`crates/slime-port/`)

Shares Z01's checking, verification, obligation, keyword, and JSON layers directly via `slime-migrate = { path = "../slime-migrate" }` (`check_with_slime`, `compare_executables`, `ParityReport`, `SlimeCheckOutcome`, `SafetyObligation`, `MigrateDiag`, `escape_ident`, `sanitize_pkg_name`, `json::*`).

| Module | Real Parser & Lowering Coverage |
| --- | --- |
| `src/common.rs`, `src/lib.rs`, `src/main.rs` | `SourceLang`, `PortEmitter` (comment preservation, `fn_stack` diagnostic attribution, `@slime-obligation` emission, `{`/`}` brace escaping for Slime string literals), `slime.toml` manifest generation, `package.blood` manifest exclusion, `slime-port {file,pkg,batch,verify}` CLI |
| `src/blood/{lex,ast,parse,emit}.rs` | Full lexer (nested `/* */`, doc comments, chars, suffixes), recursive-descent + Pratt parser (`namespace`, attrs, `struct`/`enum`/`impl`/`fn`/`test`/`property`, `needs`/`fails`, `try`/`catch`/`fail`/`is`/`defer`/`move`, dotted `Type.method` fns, tuple `for` patterns, or-patterns), emitter mapping `needs` -> `uses { ... }`, `fails` -> `Result<T, E>`, `fail` -> `return Err`, `@overflow(wrap)` -> `.wrapping_*`, `@derive(std.SoA)` -> typed `*SoA` structs + zero-copy `view_of`/`view_of_mut` aliasing, `let` -> `let mut` pre-scan, `checked_*` -> `Option` matching, `f32.to_i32()` -> `.trunc_i32()`, `usize` indexing/ranges, honest `M_BLOOD_*` diagnostics (`handler`, `extern`, `unsafe`, `comptime`, `property`, `std.perf.heap_allocs`) |
| `src/c/{lex,ast,parse,emit}.rs` | Full C11 lexer (`#define` object/function macro capture, continuations, hex/oct/bin/float suffixes, comments), parser (`typedef`, `struct`/`union`/`enum`, export-macro wrappers like `CJSON_PUBLIC(...)`, typedef names in decl position, `switch`/`for`/`do-while`/`while`/`goto`/`asm`, casts, ternary, compound ops), emitter mapping fixed-width ints (`u` -> `u32`, `ul`/`ull` -> `u64`), unsigned wrapping arithmetic, pass-by-value scalar param shadowing (`let mut x = x`), `for`-loop `continue` step injection, `test_*` + `assert`, honest `M_C_*` diagnostics (`union`, `goto`, `malloc`/`free`/`memcpy`, raw pointers, `->`, `&`, `sizeof`, `asm`, variadics, mutable globals, fallthrough) |
| `src/go/{lex,ast,parse,emit}.rs` | Full Go lexer (raw `` `...` `` strings, runes, **automatic semicolon insertion**), parser (`package`, `import`, `const` + `iota`, `var`, `type`, generics `[T any]`, methods with receivers, `if init;`, `for`/`for range`, `switch`/type switch, `defer`, `go`, `select`, composite literals incl. nested anonymous struct elements, closures), emitter mapping wrapping integers, `(T, error)` -> `Result<T, str>`, `defer`, `TestXxx(t *testing.T)` -> `test`, `t.Fatal`/`Error` -> `assert false`, pass-by-value scalar shadowing, honest `M_GO_*` diagnostics (`chan`, `go`, `select`, `interface`, type switch/assert, closures, variadics, `unsafe`, `goto`) |
| `src/ts/{lex,ast,parse,emit}.rs` | Full TypeScript lexer (template literals, regex disambiguation, BigInt, `?.`, `??`, `===`, `!==`, `>>>`, `**`), parser (`import`/`export`, `interface`, `type` aliases incl. object types & discriminated unions, `enum`, `class`, `function`, arrow fns, generic calls, `in`/`instanceof`, object method shorthand, `try`/`catch`/`throw`, `for..of`/`for..in`, `switch`), emitter mapping types, discriminated unions -> `enum`, `test`/`it` + `assert.strictEqual`/`expect().toBe` -> Slime `test`, `Math.*`, honest `M_TS_*` diagnostics (`any`/`unknown`, `async`/`await`, `try`/`catch`, `throw`, regex, `for..in`, `typeof`, optional chaining) |

## Before vs After — Three Matched Blood Programs in Repo (+ W6, W10, W1)

Baseline from [`docs/v0.1.0/evidence/orders/P06/README.md`](../P06/README.md): **0 / 60** functions translated unchanged across W2/W3/W4, with zero C, Go, or TypeScript readers in the workspace.

| Program | Functions (clean / total) | `slime check` | Slime `--lib --target c --release` `.o` | Parity vs Blood v0.0.22 |
| --- | ---: | :---: | ---: | --- |
| `w2_stable_filter` | **27 / 27 (100.00%)** | PASS (0 errors) | `41,504 B` | **315 / 315 exact** (AoS, Scalar SoA, Handle SoA) |
| `w3_particles` | **21 / 21 (100.00%)** | PASS (0 errors) | `33,432 B` | **5,165 / 5,165 exact** (incl. **5,120 IEEE-754 `f32` words**) |
| `w4_order_policy` | **12 / 12 (100.00%)** | PASS (0 errors) | `7,760 B` | **10 / 10 exact** (CRLF, `i64::MIN`/`MAX`, `u64::MAX+1`, overflow) |
| **Matched trio total** | **60 / 60 (100.00%)** | **3 / 3 PASS** | `82,696 B` | **5,490 / 5,490 exact (0 hand edits)** |
| `w6_graph_pq` *(extra)* | **7 / 7 (100.00%)** | PASS (0 errors) | `10,344 B` | **2 / 2 exact** (incl. checked `i64` overflow) |
| `w10_dsp` *(extra)* | **6 / 7 (85.71%)** (`M_BLOOD_PERF_HOOK`) | PASS (0 errors) | `4,080 B` | **2 / 2 exact** (`1677797323`, `-1166039341`) |
| `w1_stream_log` *(extra)* | `parse_err=0`, `8/8` M-clean, `4` `Result` conversions (`needs -> uses { Env, Fs, Stdio }`, `fails -> Result<(), IoError>`) | FAIL (`86` errors, external `std.json`/`std.sys`) | n/a | unverified (depends on Blood stdlib I/O/JSON APIs) |

## Cross-Language Tests & Failing Controls (`cargo test --locked --offline -p slime-port`)

**8 / 8 tests pass** (`z02_blood_parity` 1/1, `z02_c_go_ts_parity` 3/3, `z02_failing_controls` 4/4):
- **Failing controls:** malformed syntax rejected with language tag & line number for all 4 languages; `parse_err=1, prod_fns_total=0` reports `clean_prod_pct() == 0.0`; Blood (`extern`, `handler`), C (`union`, `malloc`, `goto`, raw pointer), Go (`chan`, `go`, `select`, `unsafe`), and TypeScript (`async`, `any`, `try`/`catch`, regex, `throw`) all flagged honestly with `0` falsely clean functions.
- **Passing controls:** Blood `needs { std.sys.Fs, std.sys.Clock } fails { IoErr }` -> `-> Result<i32, IoErr> uses { Fs, Clock }`; C `xorshift32` + `sum_skip_mult3` (wrapping `u32`, `#define`, `for`/`continue`) matches `clang -O2` (`270369`, `295378962`) AND passes `slime test` unedited; Go (`iota`, `(int64, error) -> Result<i64, str>`, `foldOdd` wrapping `uint32` + `continue`) matches `go test` (`487713492`) AND passes `slime test` unedited; TypeScript (discriminated union `Shape` -> `enum Shape`, `clamp`, `sumRange`, `test` + `assert.strictEqual`) matches `node --test` AND passes `slime test` unedited.

## 80 Open Permissive Packages (`20` per language)

Every package was filtered strictly via GitHub API SPDX license check (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unlicense`). Full repo URLs, commit SHAs, licenses, and per-package metrics (zero local paths): [`open20_manifest.json`](open20_manifest.json), [`open20_blood_summary.json`](open20_blood_summary.json), [`open20_c_summary.json`](open20_c_summary.json), [`open20_go_summary.json`](open20_go_summary.json), [`open20_ts_summary.json`](open20_ts_summary.json).

| Language | Packages | Files (parsed / total) | Parse err | Prod fns clean / total *(among parsed files)* | Test fns clean / total | Top honest `M_*` drivers |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Blood** (`anomalyco/blood/pkg/*`) | 20 | `23 / 247` (`9.3%`) | `224` | `267 / 267` (`100.00%` of parsed) | `24 / 24` | `M_BLOOD_UNSUPPORTED` (21) |
| **C** | 20 | `116 / 147` (`78.9%`) | `31` | `186 / 725` (`25.66%`) | `205 / 282` | `M_C_ARROW` (1,472), `M_C_RAW_PTR` (637), `M_C_ADDR_OF` (586), `M_C_SIZEOF` (273), `M_C_PRINTF` (192), `M_C_ALLOC` (148), `M_C_MUT_GLOBAL` (104), `M_C_GOTO` (68) |
| **Go** | 20 | `224 / 259` (`86.5%`) | `35` | `971 / 1,559` (`62.28%`) | `458 / 762` | `M_GO_CLOSURE` (697), `M_GO_VAR_GLOBAL` (243), `M_GO_TYPE_ASSERT` (238), `M_GO_DEREF` (170), `M_GO_VARIADIC` (162), `M_GO_INTERFACE` (86), `M_GO_TYPE_SWITCH` (37), `M_GO_UNSAFE` (35) |
| **TypeScript** | 20 | `1,088 / 3,582` (`30.4%`) | `2,494` | `231 / 318` (`72.64%`) | `191 / 218` | `M_TS_DYNAMIC` (249), `M_TS_ANY` (138), `M_TS_ASYNC` (73), `M_TS_REGEX` (60), `M_TS_TRY_CATCH` (20), `M_TS_OPTIONAL_CHAIN` (19), `M_TS_THROW` (17) |

## Reproduce

```sh
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline -p slime-cli --bin slime -p slime-port
SLIME_BIN=target/debug/slime cargo test --locked --offline -p slime-port --no-fail-fast
target/debug/slime-port pkg blood bench/v03/blood/w2_stable_filter -o target/z02-w2 --check-with target/debug/slime
target/debug/slime-port pkg blood bench/v03/blood/w3_particles -o target/z02-w3 --check-with target/debug/slime
target/debug/slime-port pkg blood bench/v03/blood/w4_order_policy -o target/z02-w4 --check-with target/debug/slime
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Note on Blood v0.0.22 oracle reproduction: use the exact SHA-256-verified archive recipe in [`docs/v0.1.0/evidence/orders/P06/README.md`](../P06/README.md#reproduce) to link `blood_w*` staticlibs against `slime build --lib --target c --release` outputs (`check_w2` -> `315/315`, `check_w3` -> `5165/5165`, `check_w4` -> `10/10`, `check_w6` -> `2/2`, `check_w10` -> `2/2`).

## Honest Missed Targets / Remaining Risks (for owner decision via `--missed`)

Consistent with `AGENTS.md`'s no-nerfs rule and Z01's honest reporting, Z02 preserves the full 85% open-package target bar intact and records these misses explicitly:

1. **85% unedited function translation across 20 open packages per language:** **met on the repo's matched Blood trio (`60/60 = 100.00%`)**, **missed on the 80 external open packages** — Blood parsed `23/247` files (`267/267` clean among parsed files; `224` files from `anomalyco/blood` HEAD `b3b3ac58` hit newer Blood v0.0.27 syntax), C parsed `116/147` (`186/725 = 25.66%` clean), Go parsed `224/259` (`971/1,559 = 62.28%` clean), and TypeScript parsed `1,088/3,582` (`231/318 = 72.64%` clean).
2. **Whole-package `slime check` and execution of every translated test in the 80 open packages:** NOT achieved (each language's real packages depend on external stdlibs/runtimes, C pointer/heap semantics, Go goroutines/interfaces/reflection, and TS dynamic objects/async/regex). End-to-end compile-and-run parity IS proved on the repo's Blood benchmarks (`W2`, `W3`, `W4`, `W6`, `W10`) and focused C/Go/TS parity tests (`clang`, `go test`, `node --test`).
3. **Minor `slime-migrate` reporting quirk (untouched, outside Z02 scope):** `slime_migrate::verify::count_json_diagnostics` reports `diag_count=1` on `{"ok":true,"package":"...","packages":1}` (which lacks a `"severity"` field); `check_ok=true` reflects the true exit status.
4. **Linux x86-64 / Windows / Linux ARM64 runs:** not yet executed for `slime-port`.
5. **Post-review C union tracking update:** per-function `M_C_UNION` attribution (union locals, typedef aliases, enclosing structs, union globals, params/returns, casts) and local anonymous `union { ... } u;` parsing were added after the initial `open20_c_summary.json` sweep (`c_union_consumers_and_local_anon_unions_are_flagged`). `open20_c_summary.json` was not regenerated after this tightening, so its C `clean_prod_pct` (`25.66%`) is an upper bound prior to per-function union tainting. `sizeof(...)` continues to emit `0usize /* sizeof(...) */` alongside `M_C_SIZEOF`.

## Wave 1J Addendum (`v0.1.0/feat/w1j-z01-z02-z03`, base `9d753c4b`)

1. **Real LP64 C `sizeof` layout computation (`crates/slime-port/src/c/{parse,emit}.rs`):**
   - `parse.rs`: preserved whitespace between tokens in `sizeof(...)` (so `unsigned int` and `struct Padded` are no longer concatenated) and preserved bare `sizeof ident` names.
   - `emit.rs`: added `eval_sizeof`, `layout_of_ctype` (recursion-guarded, checked arithmetic, field alignment + trailing struct padding, `#define` integer array dimensions, typedef aliases, local/global variable C types, LP64 pointers/longs), emitting exact `<N>usize /* sizeof(...) */` without `M_C_SIZEOF` for known layouts while keeping `0usize` + `M_C_SIZEOF` honestly for opaque/incomplete structs, unions, unsized arrays, `long double`, and unknown expressions.
2. **Extended Blood v0.0.27 parser (`crates/slime-port/src/blood/parse.rs`):**
   - Added `>>` nested-generic splitting (`pending_gt`), `#[...]`/`#![...]` attrs, `pub(crate)`/`pub(super)`/`pub(self)` visibility, `where` clauses, tuple/unit structs, `impl<T>` generics, `&self`/`&mut self`/`ref` params, `/ { Eff }` effect clauses, `&T`/`*const T`/`*mut T`/`!`/`?T`/`T?`/`dyn`/`impl`/`fn(...) -> R` types, `use ...::{...}`/`as`, `as` casts, closures (`|x| ...`, `|| ...`, `move |x| ...`), `loop`/`if let`/`while let`/`break expr`/`perform`, `match` arm `if` guards, `..base` struct updates, and prefix `..`/`..=` ranges.
   - Fixed pre-existing `eat_kw("if") && eat_kw("let")` backtracking hazard (caught by `z02_blood_parity`!) so ordinary `if ... else ...` statements never lose their `if`.
   - Unsupported constructs (`trait`, `effect`, `extern`, `handler`, `unsafe`, `comptime`, `closure`, `if_let`, `perform`) remain honestly flagged with `M_BLOOD_*` diagnostics.
3. **Verified (exit 0, macOS `arm64`):**
   - `cargo test --locked --offline -p slime-port --no-fail-fast`: **17 / 17 passed** (`z02_blood_parity` 1/1, `z02_c_go_ts_parity` 3/3, `z02_c_sizeof_and_blood` 2/2 incl. exact `clang` LP64 oracle sum `83` + 3 opaque/union/`long double` `M_C_SIZEOF` controls + Blood v0.0.27 & malformed controls, `z02_failing_controls` 5/5, `z02_review_birch_adversarial` 6/6).
   - `cargo clippy --locked --offline --no-deps -p slime-migrate -p slime-port --all-targets -- -D warnings`: **0 warnings, 0 errors**.
4. **Still open (honest offline status):** the 20 external C repos and 20 external Blood repos are not cached offline on this host (no downloads performed per `AGENTS.md`), so `open20_c_summary.json` (pre-`478a79f9` union tainting) and `open20_blood_summary.json` (`23/247` parsed) were **not** regenerated offline. Linux/Windows runs remain open.

## Wave 4C Addendum (`v0.1.0/feat/w4c-z02-port`, base `eb366bff`)

1. **Blood (`crates/slime-port/src/blood/{ast,parse,emit}.rs`):**
   - Lowered `if let` directly to `Expr::Match` (`pat => { then }, _ => { else }`) and fixed `while let` (previously discarded `_pat` and emitted `while scrut`) to `while true { match scrut { pat => { body }, _ => { break }, } }` — zero `M_BLOOD_UNSUPPORTED`.
   - Added `Expr::Closure { params, body, line }` emitting real Slime `|params| { body }` instead of `{ /* blood closure */ ... }` + `M_BLOOD_UNSUPPORTED`.
   - Preserved `MatchArm.guard: Option<Expr>` and emitted `pat if guard => body` (previously dropped).
   - Kept `handler`, `resume`, `unsafe`, `comptime`, `perform` honestly flagged with `M_BLOOD_*`.
2. **Go (`crates/slime-port/src/go/emit.rs`):**
   - Added `emit_stmts` + `match_go_err_propagate`: inside `(T, error)` / `error` `Result`-returning functions, translates idiomatic `v, err := expr; if err != nil { return ..., err }` into `let mut v = expr?` (and `err := expr; if err != nil { return ..., err }` into `expr?`).
3. **TypeScript (`crates/slime-port/src/ts/emit.rs`):**
   - Fixed `collect_ts_mut_locals` to mark receivers of mutating methods (`push`/`pop`/`shift`/`unshift`/`splice`/`sort`/`reverse`/`set`/`delete`/`clear`) as `let mut` so `const xs: number[] = []; xs.push(4);` compiles cleanly in Slime.
   - Mapped 2-arg `Math.max(a, b)` / `Math.min(a, b)` to `if a > b { a } else { b }` / `if a < b { a } else { b }`.
   - Emitted `.len().to_f64()` when `arr.length` is used in an `f64` (`number`) context (caught by live `slime test`).
4. **Verified (macOS `arm64`, `clang 23.1.8`, `go 1.27.5`, `node v26.15.1`, exit `0`):**
   - `cargo test --locked --offline -p slime-port --no-fail-fast`: **25 / 25 passed** (`z02_blood_parity` 1/1, `z02_c_go_ts_parity` 3/3, `z02_c_sizeof_and_blood` 2/2, `z02_failing_controls` 5/5, `z02_review_birch_adversarial` 6/6, `z02_review_spruce_w1j_adversarial` 4/4, `z02_w4c_multilang_parity` 4/4 — live `slime test` parity for Blood `if let`/`while let`/closure/guard, C `enum`/`switch`/`const` global/bitwise vs `clang -O2`, TS `switch`/`Math.max`/`Math.min`/`xs.push`/`xs.length` vs `node --test`, plus Go `?` propagation + `go test`).
   - `cargo clippy --locked --offline --no-deps -p slime-port --all-targets -- -D warnings`: **0 warnings, 0 errors**.
5. **Still open (honest status):** the 80 external open-source packages remain absent offline (no unapproved downloads), so `open20_*_summary.json` were not regenerated; Go's `w4c_test.go` parity ran `go test` + AST/output check (full Go stdlib `testing` + `Result` caller destructuring in `Test*` remains future work); Linux/Windows runs remain open.

## January 1 Go parallel assignment and named returns

The production change is `d2d3c2f4` on `68a02adc`. Reference cases landed in `85014884` and isolated Cargo target discovery in `b5c7bf2c`. The host ran macOS 27.3.1 arm64, Rust and Cargo 1.100.1, Go 1.27.5, Node 26.15.1, Clang 23.1.8 and Slime from `34fcce2f`.

The native Go sequence tests passed before the repair. Slime rejected `mut _` in the generated tuple pattern. The old output also emitted bare returns in functions with named results and reused a tuple assignment which failed to swap the values in Slime. The translator now stores the old values before assigning any destination, tracks each return type through destructuring, and treats names already declared in the same scope as assignment targets. It emits explicit named returns and keeps wrapping arithmetic for byte results.

The fixture runs Fibonacci, Euclid's algorithm and byte overflow in both Go and Slime. Both translated tests passed, as did all 31 Rust integration checks for the four readers. Strict Clippy passed. The release binary grew 1,408 bytes from 1,371,568 to 1,372,976 (+0.10%). The two Go integration checks took 0.32 s in the reader run. The log SHA-256 was `56a6fba2be5560bbaae7a4c8b07480a8fd94ca0ed4dfd60a43dbe51521561b28`.

With `SLIME_BIN` pointing to the optimized compiler and an isolated `CARGO_TARGET_DIR`, run

```sh
cargo test --locked --offline -p slime-port --test z02_go_parallel
cargo test --offline --locked -p slime-port --tests --no-fail-fast
cargo clippy --offline --locked -p slime-migrate -p slime-port --no-deps --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-migrate -p slime-port
wc -c "$CARGO_TARGET_DIR/release/slime-port"
```

Z02 remains provisional. Indexed and indirect parallel destinations require address capture, unknown multiple results require signatures, and bare returns involving named errors or blank results require additional lowering. Each of those forms raises a review diagnostic. This change does not establish the 85% unedited rate or test parity across 20 open packages per language.

## January 1 linked packages and grouped declarations

This follows `15a48b98`. Controls at `857aa5f3`, `bf5ab298`, `f28d9a6e` and `8843ee78` precede the corresponding fixes at `e3543b6d`, `8bb4d6bd`, `835624d6` and `7717b437`. Tests ran on macOS 27.3.1 arm64 with Rust and Cargo 1.100.1, Go 1.27.5, Clang 23.1.8, Node 26.15.1 and optimized Slime from `34fcce2f`.

A three-variable rotation lost two declarations. Parenthesized declarations failed to parse. The Go parser now keeps complete specifications and the emitter evaluates their values before introducing names. It handles explicit types, zero initialization, tuple calls, blanks and shadowing. All three native Go tests and their unedited Slime translations passed.

Five additional package checks failed initially. C and Go manifests used an invalid version, private Go functions were isolated from their callers, TypeScript lost declarations after multiline imports, nested tests were unreachable, a malformed package checked successfully against an empty root and two normalized paths silently overwrote one another. The follow-up external Go probes also exposed collisions between test packages and file-scoped aliases.

The translator now builds a module tree before writing. It links C prototypes to unique non-static definitions, keeps Go declaration scope separate from file-local import scope, preserves external Go test packages, and emits Slime imports for relative TypeScript named imports, aliases and re-exports. Unknown source versions stay unknown in the report and use `0.0.0-unversioned` in the generated manifest. Invalid or empty translations cannot pass the shared checker. Colliding paths fail before writing.

The checks ran original Go, TypeScript and C inputs first. Seven Go files passed four tests, four TypeScript files passed two tests, and two C files passed one test. The same seven tests passed after translation without edits. The package suite including the two rejection controls passed in 0.59 s. All 36 reader integration checks passed, including the three matched Blood programs. Strict Clippy passed. Set `SLIME_BIN` to the optimized compiler and use a separate `CARGO_TARGET_DIR`.

```sh
cargo test --locked --offline -p slime-port --test z02_go_parallel
cargo test --locked --offline -p slime-port --test z02_linked_packages
cargo test --locked --offline -p slime-port --tests --no-fail-fast
cargo clippy --locked --offline -p slime-port --all-targets --no-deps -- -D warnings
cargo build --locked --offline --release -p slime-port
wc -c "$CARGO_TARGET_DIR/release/slime-port"
```

Test log SHA-256 was `0b72e8c21d8a2dbbcf0989d5387a862cfb476fc8bf30aefb9c71dd3e1a19a605`. The standalone release translator grew from 1,372,976 to 1,451,088 bytes (+5.69%). Record this for qualification against the last qualified binary. No override was used.

Z02 remains provisional. These are local fixtures. Full open-package parity and the 85% threshold are unproven. Local imports do not cover general external dependencies, Go build tags and dot imports, C header preprocessing and arbitrary linkage, or TypeScript runtime module resolution and side-effect imports. Platform verification is still open.

## January 1 namespace and header imports

Starting at `77fb7b52`, control `b1349889` passed six tests but exposed
three failures. A Blood package lost grouped imports and aliases. C ignored
missing local headers and lost a shared record type, a macro and two
prototypes. The original C program compiled and ran with Clang. After the
declarations were linked, the translated code still computed 20 instead of
26 for twice the sum of 7 and 6. The narrower four-language arithmetic
control at `ddc091a5` reproduced the grouping error.

Blood changes at `0d59bf3d` resolve named and wildcard imports in a package,
including nested groups, public re-exports, aliases and namespaces split
across files. At `656a06f0` the C package reader follows local quoted includes,
processes guards per translation unit, emits shared header types once and
links referenced prototypes. Binary expression trees in C, Go and TypeScript
now preserve grouping. Go integer constants used as floating arguments and
comparison operands receive the matching floating type. Blood already
preserved the parentheses.

The 41 reader tests passed, including the three matched Blood programs.
Two more probes at `44138bb4` brought the linked-package suite to 12 passes
in 0.87 s. They cover guarded mutual includes, nested shared types,
disabled includes, and rejected cycles, external paths and ambiguous
Blood exports. The C, Go and TypeScript programs ran under their own
toolchains and passed the same checks after translation. No Blood
executable was available, so the new Blood cases use independently
calculated answers checked by executing the unedited Slime output.

Darwin 27.3 arm64, Rust and Cargo 1.100.1, Go 1.27.5, Clang 23.1.8, Node
26.15.1 and optimized Slime 0.0.10 from `34fcce2f`. Set `SLIME_BIN` to that
compiler and `CARGO_TARGET_DIR` to an isolated target directory.

```sh
cargo test --offline --locked -p slime-port --test z02_linked_packages
cargo test --offline --locked -p slime-port --tests --no-fail-fast
cargo clippy --locked --offline -p slime-port --all-targets --no-deps -- -D warnings
cargo build --offline --locked --release -p slime-port
wc -c "$CARGO_TARGET_DIR/release/slime-port"
```

Strict Clippy passed. The optimized build took 15.39 s and the standalone
translator grew from 1,451,088 to 1,544,176 bytes (+6.42%). Size against
the last qualified binary remains open. The reader and final linked-package
log SHA-256 values are `d40ab5c3c46a680fd59dbff86cfe91508e2273b5260d7796f5cefe16f7e12e1e`
and `b96adc438b98454ddb67219a3768bbde85dee7c63cd7f4e879a5dae427c4e5cc`.

The C reader still lacks general macro expansion, arbitrary preprocessor
expressions, system header translation and build-system include paths.
Blood imports are limited to package-local declarations, with unresolved
dependencies reported for review. These tests do not qualify the 20 open
packages per language, the 85% threshold or full cross-platform parity.

## January 1 whole Go package and native Blood namespace proof

At `024cbab1` Go 1.27.5 ran both original tests of the BSD-licensed
`net/http/internal/ascii` distribution package, including 11 subtests.
At `5dc78351` the translator reported all five production functions
clean but Slime rejected the package with 14 diagnostics. This distinction
matters for counting usable packages.

Implementation `cccf0552` lowers anonymous record tables, omitted fields,
byte indexes, rune comparisons and sequential testing callbacks. It preserves
UTF-8 and byte escapes, returns owned string results and generates simple
Unicode lowercase mappings from Rust's Unicode scalar data. At `de60b4c4`
the Unicode control had failed checking. Its Go and Slime versions now agree
on dotted I, sigma, Kelvin, supplementary characters and mixed byte escapes.
The negative control at `ece2012f` had shown how inlining an early return
could hide an outer assertion. Each callback now has its own return boundary.
Both failing controls fail at the intended assertions in Go and Slime.

At `f28e3e89` both unedited Go files translated and both original tests
passed on the VM and JIT. The VM test run took 6.00 ms and the JIT took
14.16 ms with compilation. This complete external package is supplementary
to the 20 pinned Go repositories. It does not replace any of them.

Correction to the earlier Blood notes. The existing Blood 0.0.27 installation
was outside PATH. Its compiler rejected the grouped `::` and `import` forms
of the earlier parser fixture. That fixture tests compatibility syntax only.
Native Blood uses full names directly. Control `05adb476` ran one test in
the original five-file Blood project but Slime rejected four unresolved
names. At `f28e3e89` both compilers pass the same test. The reader resolves
public functions and constants by their namespaces, including unqualified
sibling calls, and imports referenced symbols on demand.

Darwin 27.3 arm64, Rust and Cargo 1.100.1, Go 1.27.5, Blood 0.0.27
(`fcb6d629`), Clang 23.1.8, Node 26.15.1 and optimized Slime from
`34fcce2f`. Set BLOOD_BIN and SLIME_BIN to absolute executable paths
and CARGO_TARGET_DIR to an isolated build directory. For the external
probes, MATCH and ANSI name the original directories of the pinned
tidwall/match repository and anomalyco/blood pkg/ansi package from
`open20_manifest.json`.

```sh
cargo test --offline --locked -p slime-port --test z02_linked_packages
cargo test --offline --locked -p slime-port --tests --no-fail-fast
cargo clippy --offline --locked -p slime-port --all-targets --no-deps -- -D warnings
cargo build --offline --locked --release -p slime-port
PORT="$CARGO_TARGET_DIR/release/slime-port"
wc -c "$PORT"
GOWORK=off GOPROXY=off go test -count=1 -v net/http/internal/ascii
"$PORT" pkg go "$(go env GOROOT)/src/net/http/internal/ascii" -o "$CARGO_TARGET_DIR/final_ascii" --check-with "$SLIME_BIN" --json
"$SLIME_BIN" test "$CARGO_TARGET_DIR/final_ascii" --offline --no-record --backend jit
GOWORK=off GOPROXY=off GOFLAGS=-mod=readonly go -C "$MATCH" test -count=1 -json .
"$PORT" pkg go "$MATCH" -o "$CARGO_TARGET_DIR/pinned-match" --check-with "$SLIME_BIN" --json
(cd "$ANSI" && BLOOD_JOBS=2 "$BLOOD_BIN" test --offline)
"$PORT" pkg blood "$ANSI" -o "$CARGO_TARGET_DIR/pinned-ansi" --check-with "$SLIME_BIN" --json
```

All 48 reader tests passed including 17 linked-package cases in 1.38 s.
Strict Clippy passed. The release build took 14.92 s and grew from 1,544,176
to 1,582,992 bytes (+2.51%). Size qualification remains open. The Rust test
log SHA-256 is `38366d81319d4c552e665513ef0bfc7950aafc7d2914d0864818f91f086df5ef`.

Open failures remain. The pinned match package passed 10 native Go tests.
Its translated syntax errors fell from three to one. General closures,
runtime imports and further checking still block it. All 14 pinned ANSI
tests passed on native Blood, but neither source file parsed through the
reader. SIMD generic widths and array repetition remain open. Non-UTF-8 Go
strings, parallel subtests, cross-version Unicode differences, unusual array
initializers and complete Blood type paths require more work. No full
corpus rate, platform qualification or release acceptance is claimed.

## Blood 0.0.27 · complete ANSI package

Control `9256b5ba` passed the native two-file lane test while both files
failed to parse in the reader. The four preexisting linked Blood cases
passed. The same two-file failure affected the original ANSI package.

At `d8ae85fa` both original files of `anomalyco/blood` package `pkg/ansi`
at `b3b3ac58df3326d9992321c99a4e23195970d8d3` translated without edits.
The reader preserved 166/166 comments, all 50 functions (46 implementation
functions plus four private test helpers) and 14/14 tests. All 14 passed in
both native Blood and Slime JIT. Cases cover split control strings,
malformed bytes, differential scans and buffers larger than 32 KiB. A
second independent test checks little-endian loads and writes, resize,
private helper visibility, invalid UTF-8 replacement and a four-byte scalar.

Darwin 27.3 arm64, Rust and Cargo 1.100.1, Clang 23.1.8, Go 1.27.5,
Node 26.15.1, Blood 0.0.27 (`fcb6d629`), optimized Slime `34fcce2f`.
Set ANSI to the pinned package directory, BLOOD_BIN and SLIME_BIN to
absolute compiler paths and CARGO_TARGET_DIR to an isolated build directory.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1
cargo test --locked --offline -p slime-port --tests --no-fail-fast
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-port
PORT="$CARGO_TARGET_DIR/release/slime-port"
OUT="$CARGO_TARGET_DIR/check-ansi"
wc -c "$PORT"
(cd "$ANSI" && BLOOD_JOBS=2 "$BLOOD_BIN" test --offline)
/usr/bin/time -p "$PORT" pkg blood "$ANSI" -o "$OUT" --json
"$SLIME_BIN" check "$OUT" --offline
"$SLIME_BIN" test "$OUT" --offline --no-record --backend jit
wc -c "$OUT"/src/*.slime
```

All 50 reader tests passed including 19 linked-package tests in 1.91 s.
Strict Clippy passed. The 16.46 s release build produced a 1,637,024-byte
reader, up 54,032 bytes from 1,582,992 (+3.41%). Translation took 0.08 s
and emitted 97,551 bytes. Slime checked with zero errors and tested in
1,639.88 ms including 400.61 ms compilation. Reader log SHA-256
`2257dd52616d91449b2d97e967879bd86d591d889f680c1c9f606e3d686ed232`.
Slime test log SHA-256
`4c28327b593cd14de82bc6e3c7f1352701686ebcdcc4b6e5566c5db95b102760`.

This establishes one pinned package. The 20-package threshold for each
language, cross-platform qualification, size and performance remain open.
Lane operations use portable fixed arrays with scalar loops for u8x16
and u8x32. Hardware vectorization is unverified. Automatic private test
placement currently covers one implementation file per namespace and
internal test files with no exports or imports. More complex array length
expressions produce parse errors. Go tidwall/match still needs work.

## Go · original tidwall/match package

`b027ce1c` recorded native Go success and translation failures on a
two-file project with an aliased UTF-8 import, multibyte suffixes and a
local test closure. The distribution ASCII package remained green. In the
pinned matcher the previous reader translated ten of thirteen functions
cleanly and two of ten tests still needed edits. The generated package
did not parse.

At `35148749`, both unmodified files at `tidwall/match` revision
`999f273fdfa572bdedcba9fad4590c63b58c5263` translated with zero reader
diagnostics and zero Slime checker errors. All 117 comments, thirteen
functions including both benchmark entry points and ten tests survived.
Native Go passed 10/10. Slime's native backend ran the same ten generated
test entry points with 10/10 passing, including the one-million-iteration
random test and both one-second depth assertions. The native invocation
of the depth test took 636.794 ms. A separate negative control using
`Clock.now_ns()` around a 500,000-byte allocation with an intentionally
inverted timer assertion trapped as expected.

**JIT qualification remains open.** JIT passed 9/10. The depth test took
3,237.26 ms and failed its first one-second check. A separate consumer
confirmed all three match results before tripping an independent time
assertion at 3,226.03 ms. The upstream assertions and thresholds are
unchanged.

Darwin 27.3 arm64, Rust and Cargo 1.100.1, Clang 23.1.8, Go 1.27.5,
Node 26.15.1, Blood 0.0.27. Set MATCH to the pinned source directory and
BLOOD_BIN to the native executable. SLIME_BIN points to an optimized
build from the separate clock worktree with clock support `0d2a7ad0`
(branch tip `497c103d` includes the usage text updates). Executable SHA-256
`54df040e9862e79effa0b7f39740cb13e9b7662c42796253503b410b03fb693c`.
Set CARGO_TARGET_DIR to an isolated build directory.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1
cargo test --locked --offline -p slime-port --tests --no-fail-fast
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-port
PORT="$CARGO_TARGET_DIR/release/slime-port"
OUT="$CARGO_TARGET_DIR/check-match"
wc -c "$PORT"
GOWORK=off GOPROXY=off GOFLAGS=-mod=readonly go -C "$MATCH" test -count=1 -v .
/usr/bin/time -p "$PORT" pkg go "$MATCH" -o "$OUT" --json
"$SLIME_BIN" check "$OUT" --offline
wc -c "$OUT"/src/*.slime
i=0
for name in testmatch testwildcardmatch testrandominput testallowable testispattern testlotsastars testlimit testsuffix testnocase testmaxdepth; do
    "$SLIME_BIN" run "$OUT" --fn "__test_${i}_${name}" --backend native --no-record --json || exit 1
    i=$((i+1))
done
"$SLIME_BIN" test "$OUT" --offline --no-record --backend jit --allow-clock
```

The independent JIT timing consumer uses a new package beside the output.

```sh
D="$CARGO_TARGET_DIR/depth-check"
mkdir -p "$D/src"
cat > "$D/slime.toml" <<EOF
[package]
name = "depth"
version = "0.1.0"
edition = "0.5"
[lib]
path = "src/lib.slime"
[dependencies]
match_ = { path = "$OUT" }
EOF
cat > "$D/src/lib.slime" <<'EOF'
use match_.{Match}
test "large input values and time" uses { Clock } {
    let a = "a".repeat(500000usize)
    let start = Clock.now_ns()
    assert !Match(a.as_bytes(), "*a*b*a*a*a*a*a*a*a*a*b*a".as_bytes())
    let elapsed = Clock.now_ns() - start
    assert Match(a.as_bytes(), "*a*a*a".as_bytes())
    assert Match("".as_bytes(), "**".as_bytes())
    assert elapsed <= 1000000000u64, "slow first search"
}
EOF
"$SLIME_BIN" test "$D" --allow-clock --backend jit --offline --no-record
```

Strict Clippy and all 52 reader tests passed, including 21 linked cases in
3.34 s. The release build took 16.35 s. The reader grew from 1,637,024 to
1,675,776 bytes (+2.37%). Translation took 0.08 s and produced 34,958
bytes. Generated source SHA-256
`42feeb111d90466836a537a488867c95b14adf4bed26968a797958771549e8d5`.
Native transcript SHA-256
`bd7d2f148b665bca26731c15ef5944744ddd3cbc5a98fc8f4c7e20c330010d83`.
JIT transcript SHA-256
`39e5b0474b931f34ad3d655c99b632ca6aa29ff5870ad733d1d68dc4e3241eb3`.

The reader uses byte views for Go string parameters in UTF-8 packages.
It preserves malformed bytes during decoding and in byte-backed returns.
An independent native and translated test covers valid and malformed
encodings of the replacement scalar, overlapping prefix rebinding and
a private spread array. Malformed source string literals, arbitrary
mutable package globals, general variadic functions and arbitrary
closures remain open. Live time-seeded random input uses Slime's own
generator. The test runs every original iteration, but random bytes are
not expected to match across runs and deterministic Go seeds need
separate support. No general stream-compatibility claim is made. The
twenty-package targets, JIT timing, cross-platform and size qualification
remain open.

## C · pinned pcg-c-basic library

At implementation `78019348`, the unmodified library at
[imneme/pcg-c-basic](https://github.com/imneme/pcg-c-basic/tree/bc39cd76ac3d541e618606bcc6e1e5ba5e5e6aa3)
(Apache-2.0) translates with all six functions and 50 comments intact.
The upstream repository has no tests. A separate C consumer compares
73 answers from Clang against the generated code on the Slime VM, JIT
and native backend. All 219 comparisons passed, including first use
before seeding, independent package and local state, repeated calls and
large odd bounds. No edits to generated Slime were needed.

The proof commits are `c0faa9ea`, `4f0137b6`, `07a29e6d` and
`67fd8e0b`. Before repair, valid C failed in both units of the first
case while the other five selected controls passed. Other cases exposed
an unresolved static initializer, discarded field designators, and an
indexed pointer incorrectly mapped to one record. The new reader
resolves typed struct borrows and propagates private integer record state
through the call graph, including calls between different source files.
Slime library consumers construct this state once with the generated
initializer and pass it as the final mutable argument to stateful
functions. Generated entry points and tests handle this automatically.

Host and tools match the preceding Go entry, with Python 3.15.3 and
macOS 27.3.1 arm64. Set PCG to the pinned checkout, BASE_PORT to the
release reader at `e1c5291b`, SLIME_BIN to the optimized compiler above,
BLOOD_BIN to Blood 0.0.27 and CARGO_TARGET_DIR to a separate directory.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1
git -C "$PCG" rev-parse HEAD
"$BASE_PORT" pkg c "$PCG" -o "$CARGO_TARGET_DIR/pcg-before" --json
cargo test --locked --offline -p slime-port --tests --no-fail-fast
cargo test --locked --offline -p slime-port --test z02_failing_controls --test z02_linked_packages c_
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-port
PORT="$CARGO_TARGET_DIR/release/slime-port"
OUT="$CARGO_TARGET_DIR/pcg-final"
wc -c "$BASE_PORT" "$PORT"
/usr/bin/time -p "$PORT" pkg c "$PCG" -o "$OUT" --json
"$SLIME_BIN" check "$OUT" --offline
find "$OUT/src" -name '*.slime' -exec wc -c {} +
/usr/bin/time -p python3 -B crates/slime-port/tests/compare_pcg_basic.py "$PCG" "$PORT" "$SLIME_BIN"
```

All 56 reader integration tests passed in 8.99 s before the final
indexed-pointer sizeof correction. All 10 selected checks, strict
Clippy and the three-engine comparison passed after it. The final
comparison took 0.85 s. Generated library sources occupy 6,410 bytes.
The release reader grew from 1,675,776 to 1,783,808 bytes (+6.45%).
Size qualification remains open.

The full upstream tree improved from four parse failures in four C units
to three. Its three separate demo executables remain untranslated.
Checking the emitted library alone cannot qualify that tree. Local
anonymous enums, libc command-line handling, formatted output and
multiple executable targets remain open. General pointer aliasing,
arbitrary macros, non-record globals, the 20-package targets and
cross-platform checks also remain open.

## TypeScript · complete pinned vercel/ms compiler project

At `a7fe3014`, the reader translated seven implemented functions and
all 167 tests in the [MIT-licensed vercel/ms project](https://github.com/vercel/ms/tree/4ff48cec099f0514c3e9bbca18706c9c21122bfb).
TypeScript's project configuration resolves to exactly the five files in
`src`. The comparison checks that set, runs the original Jest suites and
compares all test names including repeated titles, suite paths and
outcomes against the Slime JIT. Both passed 167/167. No source files or
generated tests were edited. All 59 source comments were retained.

The previous reader at `2ac31c5b` failed to parse the implementation
and registered zero of the nested tests. Proof commits `c72e57b5`,
`4c8bdb76` (fixture quoting corrected in `1f731dda`) and `b69a22c9`
also compare independent Node cases. The wrong signed-zero expectation
and missing exception both failed as intended in the translated tests.

Guarded modules lower primitive overloads to tagged inputs and fallible
results. This keeps invalid calls observable by the original tests.
Named captures use the Slime text library, with a generated path
dependency. A compiler outside its source checkout can set
SLIME_TEXT_DIR to an existing Slime text package. The tests exercise
UTF-16 string length, missing captures, literal defaults, option flags,
strict equality, case folding, decimal units and negative rounding.

Host and Slime binary match the C entry. Node 26.15.1, pnpm 10.33.0,
TypeScript 5.8.3, ts-jest 29.4.0 and Jest 30.0.5. Set MS to the pinned
checkout and BASE_PORT to the optimized reader at `2ac31c5b`.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1
git -C "$MS" rev-parse HEAD
(
    cd "$MS"
    CI=true pnpm --config.manage-package-manager-versions=false --store-dir "$CARGO_TARGET_DIR/store" install --ignore-scripts --frozen-lockfile
    node node_modules/typescript/bin/tsc --showConfig
    node node_modules/jest/bin/jest.js --runInBand
)
cargo test --locked --offline -p slime-port --tests --no-fail-fast
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-port
PORT="$CARGO_TARGET_DIR/release/slime-port"
wc -c "$BASE_PORT" "$PORT"
"$BASE_PORT" pkg ts "$MS/src" -o "$CARGO_TARGET_DIR/ms-before" --json
"$PORT" pkg ts "$MS" -o "$CARGO_TARGET_DIR/ms-whole" --json
/usr/bin/time -p python3 -B crates/slime-port/tests/compare_ts_project.py "$MS" "$PORT" "$SLIME_BIN"
```

All 59 reader tests passed in 9.62 s. Strict Clippy passed. Release
build time was 18.47 s. The reader grew from 1,783,808 to 1,858,176
bytes (+4.17%). The final comparison took 5.47 s, including 4,696.584 ms
in Slime's JIT. Generated Slime sources totaled 104,441 bytes.

The separate whole-repository scan still reports one parse failure in
lint-staged configuration and two external tool imports in Jest and
tsdown configuration. These files are outside the compiler's input set.
The project comparison does not establish general JS semantics for
dynamic object shapes, arbitrary coercions, regex dialects, closure
fixtures, exception types or lossless number formatting. Performance,
size, cross-platform and the full 20-project TypeScript bar remain open.

### Guarded block scopes

The independent review of `c25cf26e` returned an inner constant after
its enclosing block ended. The additional Node fixture at `fd2e5d63`
also reproduced a leaked local type hiding a numeric module constant.
At `acfa4a4c` explicit blocks and both branch directions preserve the
outer local, capture, ownership and type tables. All five TypeScript
package checks and the four independent JIT cases passed. Strict Clippy
passed. The 167 test names and results matched again in 4,524.97 ms of
Slime JIT time. The optimized reader now occupies 1,859,216 bytes.
Set REVIEW to the reviewer's separate measure source directory.

```sh
cargo test --offline --locked -p slime-port --test z02_linked_packages typescript_
"$CARGO_TARGET_DIR/debug/slime-port" pkg ts "$REVIEW" -o "$CARGO_TARGET_DIR/review" --json
"$SLIME_BIN" test "$CARGO_TARGET_DIR/review" --backend jit --no-record --offline
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --release --offline --locked -p slime-port
wc -c "$CARGO_TARGET_DIR/release/slime-port"
python3 -B crates/slime-port/tests/compare_ts_project.py "$MS" "$CARGO_TARGET_DIR/release/slime-port" "$SLIME_BIN"
```

## C · three executables in one package

The unmodified four translation units of
[imneme/pcg-c-basic](https://github.com/imneme/pcg-c-basic/tree/bc39cd76ac3d541e618606bcc6e1e5ba5e5e6aa3)
include three separate C programs. The reader at `57976a76` missed
all three, reporting three parse failures despite a clean 6/6 for
the library. The independent Clang controls at `c4029fa2` passed both
expected outputs. Translation failed on one source and marked one
of the other three functions clean. The unsafe format and raw address
control passed.

At `ab17a03e` each executable has its own manifest under bin, calling
a module in the common translated library. All four sources parse and
all 170 comments survive. The default reader still reports eight
address casts and one mutable global, leaving 9/12 functions clean.
The demos' optional random mode uses process-local pointer values,
including a host function address, for seeding. For programs treating
those values only as opaque numeric salts, the explicit
`--c-opaque-addresses` option supplies distinct symbol offsets from a
clock-derived process base. This mode translates 12/12 with zero
diagnostics, no trusted code and no edits to source or output.
It cannot preserve physical addresses or pointer ordering. Returning
an address or borrowing an element through an unproven offset still
requires review.

macOS 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8, Python 3.15.3,
Blood 0.0.27 and optimized Slime `497c103d`. Set PCG to the pinned
checkout, BASE_PORT to the previous release-mode reader, SLIME_BIN and
BLOOD_BIN to the matching tools and CARGO_TARGET_DIR to an isolated
directory.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 BLOOD_NO_VERDICT_CACHE=1
git -C "$PCG" rev-parse HEAD
git -C "$PCG" status --short
"$BASE_PORT" pkg c "$PCG" -o "$CARGO_TARGET_DIR/before" --json
cargo test --offline --locked -p slime-port --test z02_c_programs
cargo test --locked --offline -p slime-port --tests --no-fail-fast
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
/usr/bin/time -p cargo build --offline --locked --release -p slime-port
PORT="$CARGO_TARGET_DIR/release/slime-port"
wc -c "$BASE_PORT" "$PORT"
"$PORT" pkg c "$PCG" -o "$CARGO_TARGET_DIR/strict" --json
/usr/bin/time -p python3 -B crates/slime-port/tests/compare_pcg_demos.py "$PCG" "$PORT" "$SLIME_BIN"
```

All 62 reader tests passed before adding the extra escaping-pointer
control. The final focused run passed all three executable tests in
2.34 s. Strict Clippy passed. Release-mode build took 17.33 s. Reader
size grew from 1,859,216 to 1,897,296 bytes (+2.05%). This growth
needs qualification alongside earlier size changes.

The external comparison took 4.33 s. Each engine matched all 15,036
bytes across 18 deterministic runs including default, zero, negative,
non-numeric and signed decimal prefix counts. Native binaries took
actual process arguments. VM and JIT called the generated entry points
with explicit argument vectors. For random mode all engines additionally
produced valid 65-flip, 33-roll and 52-card rounds. Native launches
also yielded distinct rounds. No claim of matching host-specific
random output, arbitrary C pointer arithmetic, locale-specific parsing,
binary printf output beyond ASCII characters, or complete corpus
qualification. This is the same package as the library proof above.

## Blood · pinned color package

At 7ead18e8, only 4 of 8 files parsed, 59 functions and 10 tests reached
the emitter, and the checker failed. The 59/59 local clean count hid
the missing files. At b5f98725 all eight original files translated with
121 production functions, 50 tests, 206 comments, 12 Result conversions
and no reader diagnostics or obligations. Native Blood, Slime VM and JIT
each passed all 50 original tests. VM took 2.57 s. JIT took 6.45 s
including compilation. The preceding ANSI package still passed 14/14
on JIT. No translated sources or expected outputs were edited.

Proof commits b6cd5923, 58bd5d89, a280edd5, 4caf864a, f721e08f and cb0307d5
exercise records, grammar, runtime budgets, direct rounding, evaluation
order and IEEE input. The original half-subnormal reference had the wrong
side of the tie. Commit 478b3337 retains that input and adds the true lower
neighbor. Both Python Decimal at precision 170 and C strtof confirmed the
correction. Arithmetic changes 2050ca48, d2f3520c and 0dfa97f6 preserve
the original strict grammar and add distinct signed decimal and IEEE
token entry points. Conversion uses exact single-operation fast paths
and bounded integer division for other tokens. A 58-token Rust reference
compared both precisions on VM, JIT, native and Wasm in 2.48 s. The
two signed grammar tests, two midpoint tests and ten Blood package
checks passed, including a deliberately exceeded runtime budget.

On macOS 27.3 arm64, Rust 1.100.1, Python 3.15.3, Blood 0.0.27 and LLVM
23.1.8, set BLOOD_SRC to a local anomalyco/blood checkout and BLOOD_BIN
to the absolute path of the compiler. The generated code needs both the
[scalar functions](scalar64.md) and [allocation observer](heap-observation.md).
Before integration, assemble an isolated CLI with those dependencies as
shown below. Once integrated, build the CLI directly from that tree.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
export OUT="$(mktemp -d)"
git worktree add --detach "$OUT/compiler" 03ba872c
git -C "$OUT/compiler" cherry-pick 2050ca48 d2f3520c 0dfa97f6
(cd "$OUT/compiler" && cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$OUT/compiler/target/debug/slime"
cargo build --release --locked --offline -p slime-port
export PORT="$PWD/target/release/slime-port"
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
"$SLIME_BIN" test crates/slime-port/tests/blood_decimal_inputs.slime --backend jit --no-record
"$SLIME_BIN" test crates/slime-port/tests/decimal_rounding.slime --backend jit --no-record
time python3 -B crates/slime-port/tests/blood_decimal_reference.py
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/color" && "$BLOOD_BIN" test --offline)
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
python3 - <<'PY'
from pathlib import Path
import os, json
reports = [json.loads(p.read_text()) for p in (Path(os.environ["OUT"])/"ports").glob("*.json")]
assert len(reports) == 20
for key in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(key, sum(r[key] for r in reports))
PY
"$SLIME_BIN" test "$OUT/ports/color" --backend vm --offline --no-record
"$SLIME_BIN" test "$OUT/ports/color" --backend jit --offline --no-record
"$SLIME_BIN" test "$OUT/ports/ansi" --backend jit --offline --no-record
wc -c "$PORT" std/io.slime
```

The pinned 20-package Blood scan rose from 33 to 99 parsed files out
of 247. Parsed function counts rose from 478 to 2,026 and parsed test
counts from 103 to 358. Two complete packages have native parity.
The remaining 18 are unqualified, including packages where an empty
root passes checking. Other failures include multiple error types,
closures, additional standard operations and runtime budgets for
metrics besides allocations. The package migration target remains open.
The release reader grew from 1,897,296 to 1,989,376 bytes (+4.85%).
This tool-size increase remains recorded for optimization and review.
The standard IO source grew from 44,617 to 50,153 bytes. The corpus run
uses VM and JIT for the full package. Four-engine decimal parity alone
does not qualify native or Wasm execution of all 50 package tests.

## Pinned LZ4 block and frame package

Reader commit `dccd5f6c` builds on `00a79ddd`. Run it with the compiler from
`5215abc2`, which supplies dense buffer capacity and runtime heap counts.
The host was macOS 27.3.1 arm64 with Rust 1.100.1, LLVM 23 and Blood
0.0.27 (fcb6d629). The same pinned sources produced zero parsed files out
of ten on the prior reader. Its empty output checked successfully, so the
proof counts files, functions and tests separately.

Proof `63930851` checks typed loops, open slices, default arguments and
the eighth seeded run. Proof `a0166511` checks a warmed and a growing
vector under an identical zero-allocation ceiling. The earlier reader
rejected both paths statically. The pinned Blood guide in
`docs/guide/perf.md` specifies runtime budgets on functions. The reader
checks the measured allocation delta on every normal or error return,
including when the attribute omits the runtime flag. The growing call
fails as required. The check fires at function exit, while Blood can
trap at the allocating instruction itself. Proof `95d62e1f` covers
overlapping writes, bounded loans, spare cursor rollback, initialized
tail bytes and short commits.

Use local checkouts `BLOOD_SRC` and `CAPACITY_TREE` at the revisions below.
Set `BLOOD_BIN` to the Blood executable and `OUT` to a fresh scratch path.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$CAPACITY_TREE" && cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$CAPACITY_TREE/target/debug/slime"
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
cargo build --release --offline --locked -p slime-port
export PORT="${CARGO_TARGET_DIR:-$PWD/target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports" "$OUT/checksum"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/lz4" && "$BLOOD_BIN" test --offline) >"$OUT/native.log" 2>&1
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
python3 - "$OUT/ports" <<'PY'
from pathlib import Path
import json, sys
reports = [json.loads(p.read_text()) for p in Path(sys.argv[1]).glob("*.json")]
assert len(reports) == 20
for k in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(k, sum(r[k] for r in reports))
r = next(r for r in reports if r["package"] == "lz4")
assert r["files_total"] == 10 and r["parse_errors"] == 0
assert r["prod_fns_clean"] == r["prod_fns_total"] == 126
assert r["test_fns_clean"] == r["test_fns_total"] == 107
PY
"$SLIME_BIN" test "$OUT/ports/lz4" --no-record --offline --backend jit --jobs 2 >"$OUT/jit.log" 2>&1
tail -1 "$OUT/native.log"
tail -1 "$OUT/jit.log"
for file in package xxh32 xxh32_tests; do
    cp "$OUT/source/pkg/lz4/$file.blood" "$OUT/checksum/"
done
(cd "$OUT/checksum" && "$BLOOD_BIN" test --offline)
"$PORT" pkg blood "$OUT/checksum" -o "$OUT/checksum-port" --json
"$SLIME_BIN" test "$OUT/checksum-port" --backend vm --offline --no-record
"$SLIME_BIN" test "$OUT/ports/ansi" --backend jit --offline --no-record
"$SLIME_BIN" test "$OUT/ports/color" --backend jit --offline --no-record
wc -c "$PORT" "$OUT/ports/lz4/src/block.slime"
shasum -a 256 "$OUT/native.log" "$OUT/jit.log" "$OUT/ports/lz4/src/block.slime"
```

All 14 focused migration checks passed and strict crate Clippy passed.
The reader emitted all 126 functions, 107 tests and 279 comments from
5,076 lines, with no port diagnostics or obligations. The original Blood
suite passed 107/107 without skips, including eight seeded tests with
eight cases each. The unmodified checksum subset passed 6/6 on Blood
and Slime VM (25.05 seconds on VM). The ANSI and color regressions
passed 14/14 and 50/50 on JIT.
The full Slime JIT suite passed 107/107 in 101.66 seconds, including
the overlapping distance-copy, 8 MiB legacy frame, valid and malformed
checksums, dictionary reuse and allocation limits. SHA-256 values for
the native log, JIT log and 251,644-byte generated module respectively
are `e599bd2fca505193e2e7e5c2c0aa8bb7bc772ee7e594a537ed5267a3be71fd4f`,
`41683896ad3ef39ed161fa9f4f53a7ec50f87e1d36c19602bfaf0ef5e813ce8f` and
`5cef61d0b72dd1fad6d5617f61d540ac4ea03102b6fd30d661b9f80bf25fe4b0`.

The 18.62-second release reader build grew from 1,989,376 to 2,059,440
bytes (+3.52%). Keep that tool-size miss on the optimization backlog.
The 20-package scan now parses 122/247 files, 2,374 functions and 562
tests, up from 99 files, 2,026 functions and 358 tests. Only three full
Blood packages have native-source parity so far. The remaining 17,
the 85% language-wide target and full VM, native and Wasm execution
of LZ4 remain open. This run covers the default eight-case seed set.

## January 1 · Blood SemVer and record protocols

On macOS 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8 and Blood 0.0.27,
proof `37bfbe28` caught a lost checked error binding. The native input
passed while the reader at `3760685b` rejected the pattern, parsed 5/6
SemVer files, emitted only six tests and left 29 Slime check errors.
Implementation `fece6574` uses the checked borrowed UTF-8 API from
`1849b80b`. Use that Slime worktree as `UTF8_TREE`, a local Blood
checkout as `BLOOD_SRC`, its compiler as `BLOOD_BIN`, and an empty
scratch directory as `OUT`.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$UTF8_TREE" && cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$UTF8_TREE/target/debug/slime"
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo build --release --offline --locked -p slime-port
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-$PWD/target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/semver" && "$BLOOD_BIN" test --offline) >"$OUT/native.log" 2>&1
tail -1 "$OUT/native.log"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
python3 - "$OUT/ports" <<'PY'
from pathlib import Path
import json, sys
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for k in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(k, sum(r[k] for r in reports))
r = json.loads((root / "semver.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == r["prod_fns_total"] == 113
assert r["test_fns_clean"] == r["test_fns_total"] == 16
PY
for backend in vm jit; do
    "$SLIME_BIN" test "$OUT/ports/semver" --offline --no-record --backend "$backend" >"$OUT/$backend.log" 2>&1
    tail -1 "$OUT/$backend.log"
done
"$SLIME_BIN" test "$OUT/ports/lz4" --offline --no-record --backend jit --filter "warmed slice" --filter rollover --filter "rollback"
for pkg in ansi color; do
    "$SLIME_BIN" test "$OUT/ports/$pkg" --offline --no-record --backend jit
done
wc -c "$PORT" "$OUT/ports/semver/src/error.slime"
shasum -a 256 "$OUT/native.log" "$OUT/vm.log" "$OUT/jit.log" "$OUT/ports/semver/src/error.slime"
```

All six source files, 2,784 lines, 113 production functions, 16 tests and
194 comments translated without edits. All 16 native tests passed without
skips. VM passed 16/16 in 5.05 seconds and JIT passed 16/16 in 12.70 seconds
including compilation. This covers the 512-version ordering comparison,
malformed pre-releases and all eight original heap budgets. The 16 linked
Blood regressions include a forced hash collision with replacement and
ordered moves, plus a negative checked-error case. Strict Clippy, both
selected LZ4 regressions, all 14 ANSI tests and 50 color tests passed.

SHA-256 for native, VM, JIT and the 116,846-byte generated module respectively
are `4faa3f39dd4d63b5c626180db42253280fe5a0f6d027783a722329cefb48affe`,
`ec83cb9fcfbd087adc6e40e4a19edd985fdf5d1940d516bad2905d4188e8f30c`,
`3e98a0ba1464bb9ac3c7909a74d106204157d7fcc30298a27aed57899adeab24` and
`28adc7d9b6cd90f5f55157dcd10072d775778a9c98073fd3c1035a22c024e859`.

The release reader built in 19.64 seconds and grew from 2,059,440 to
2,115,280 bytes (+2.71%). Keep size and quadratic insertion sorting on
the optimization backlog. The corpus scan reached 124/247 files, 2,386
functions and 598 tests parsed. Four complete Blood packages have source
parity. Sixteen still need work, including typed multi-error catches,
more generic protocols and wider map operations. The 85% target and
cross-platform qualification remain open.

## January 1 · Blood Rational and signed arbitrary precision

At reader `0ec27eed`, 181 of the 183 Rational functions translated cleanly
but the Slime checker reported 442 errors. Native Blood passed. Proofs
`e8d4746f`, `20650128`, `0edae57f` and `4fb62f77` cover carries, wide
division, signed multiword arithmetic and casts, error precedence, plus
the 23-byte inline text boundary. Implementations `616d8b51` and
`cc449196` use the Slime engine at `e6e1aea2` for typed mutable slices,
borrowed UTF-8 and enum moves. Set `ENGINE_TREE` to that checkout,
`BLOOD_SRC` to a Blood source checkout, `BLOOD_BIN` to its compiler and
`OUT` to a fresh directory. The local run used macOS 27.3.1 arm64, Rust
1.100.1, Clang 23.1.8 and Blood 0.0.27.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
python3 -B crates/slime-port/tests/test_bigint_values.py
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo build --release --offline --locked -p slime-port
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-$PWD/target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/rational" && "$BLOOD_BIN" test --offline) >"$OUT/native.log" 2>&1
tail -1 "$OUT/native.log"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
python3 - "$OUT/ports" <<'PY'
from pathlib import Path
import json, sys
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for k in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(k, sum(r[k] for r in reports))
r = json.loads((root / "rational.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == r["prod_fns_total"] == 183
assert r["test_fns_clean"] == r["test_fns_total"] == 24
assert r["comments_total"] == r["comments_emitted"] == 369 and r["result_conversions"] == 32
PY
"$SLIME_BIN" test "$OUT/ports/rational" --offline --no-record --backend jit --jobs 2 >"$OUT/jit.log" 2>&1
"$SLIME_BIN" test "$OUT/ports/rational" --offline --no-record --backend vm --filter 'zero-alloc' --filter 'parse and format' --filter 'zero and non-pow5' --filter 'to_exact_decimal_str and' --filter 'limbs_to_bigint' >"$OUT/vm.log" 2>&1
tail -1 "$OUT/jit.log"
tail -1 "$OUT/vm.log"
"$SLIME_BIN" test "$OUT/ports/semver" --offline --no-record --backend vm
wc -c "$PORT" "$OUT/ports/rational/src/codec.slime"
shasum -a 256 "$OUT/native.log" "$OUT/vm.log" "$OUT/jit.log" "$OUT/ports/rational/src/codec.slime"
```

All six files, 4,797 lines, 183 production functions, 24 tests and 369
comments translated without edits. All 24 original cases passed in Blood
and Slime JIT (45.05 seconds including 39.87 seconds compilation). Five
VM cases passed in 1.41 seconds including the zero-allocation fast path
and 1,025-limb compile-time round trip within the original step limit.
The final catch inference repair for SemVer preserved the entire tested
Rational module byte for byte. All 16 SemVer VM tests, 20 linked Blood
tests and strict Clippy passed. Python provided 15 signed arithmetic
vectors checked on VM, JIT, native and Wasm, including 1,023-bit input
and ties in binary64 rounding.

SHA-256 for the native, VM and JIT logs and the 245,454-byte generated
module, respectively, are
`ece35ee7d89cccb437eea29f77cc47934412e345db4dac71cad3ef1b6956cb9b`,
`a5421f435cf67d187f2e9cbca8180ec67f883ad460753098d71771c8d57ec7a9`,
`ac116f5d224f3162422dcf45ab7ebaa233d2f99110575b5137ad35048722db81` and
`8a23c3674db723f725955d477777200405939e5f61a2d40aa6ac6e43e0ae7998`.

The release reader built in 21.28 seconds and grew from 2,115,280 to
2,184,192 bytes (+3.26%). Track size and multiword division speed on
the optimization backlog. Five Blood packages have complete source-test
parity. This scan still parsed 124/247 files, 2,386 functions and 598
tests. The other 15 packages, the 85% language target and full Rational
execution on VM, native and Wasm remain open.

## January 1 · Blood Decimal, checked defaults and JSON

Reader `27f71d7c` parsed 5/7 Decimal files, skipped both test files
and left an unresolved JSON protocol. Proofs `1dbf5247`, `18891465`
and `d9528fc5` cover lazy defaults, precise error propagation, escaped
Unicode, duplicate keys and nested unknown fields. Implementation
`ca6b434c` uses `std.io.fmt_f64_shortest` from `2a7a3e7e`.
Set `ENGINE_TREE` to that Slime checkout, `BLOOD_SRC` to a Blood
checkout, `BLOOD_BIN` to the native compiler and `OUT` to a new empty
directory. Local machine and tools were macOS 27.3.1 arm64, Rust
1.100.1, Clang 23.1.8 and Blood 0.0.27.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo build --release --offline --locked -p slime-port
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-$PWD/target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/decimal" && "$BLOOD_BIN" test --offline) >"$OUT/native.log" 2>&1
tail -1 "$OUT/native.log"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
python3 - "$OUT/ports" <<'PY'
from pathlib import Path
import json, sys
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for k in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(k, sum(r[k] for r in reports))
r = json.loads((root / "decimal.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == r["prod_fns_total"] == 160
assert r["test_fns_clean"] == r["test_fns_total"] == 16
assert r["comments_total"] == r["comments_emitted"] == 425 and r["result_conversions"] == 62
PY
"$SLIME_BIN" test "$OUT/ports/decimal" --offline --no-record --backend jit --jobs 2 >"$OUT/jit.log" 2>&1
"$SLIME_BIN" test "$OUT/ports/decimal" --offline --no-record --backend vm --filter 'layout, constants' --filter 'text, scientific' --filter 'zero heap' --filter 'O(n log n)' --filter 'allocate with equal' --filter 'exact arithmetic' >"$OUT/vm.log" 2>&1
tail -1 "$OUT/jit.log"
tail -1 "$OUT/vm.log"
"$SLIME_BIN" test "$OUT/ports/rational" --backend vm --offline --no-record --filter "zero-allocation" --filter "comparisons"
"$SLIME_BIN" test "$OUT/ports/semver" --backend vm --offline --no-record --filter "ordering"
wc -c "$PORT" "$OUT/ports/decimal/src/arith/div.slime"
shasum -a 256 "$OUT/native.log" "$OUT/vm.log" "$OUT/jit.log" "$OUT/ports/decimal/src/arith/div.slime"
```

All 4,199 source lines, seven files, 160 functions, 16 tests and 425
comments translated without edits. Blood and Slime JIT each passed all
16 tests. JIT took 15.45 seconds including 10.37 seconds compilation.
Six VM cases passed in 0.35 seconds. These cover all original allocation
limits, both byte orders, Unicode escapes, quotient rounding and the
16-byte layout. The full JIT suite includes the source's independent
BigInt differential arithmetic across seven rounding modes. All 23
linked Blood regressions, both Rational and both SemVer checks and
strict Clippy passed.

SHA-256 for native, VM and JIT logs and the 245,698-byte generated
module respectively are
`4faa3f39dd4d63b5c626180db42253280fe5a0f6d027783a722329cefb48affe`,
`02df833cfb0ca3efb20db53df11176916144679ea6041071688706923cc7c963`,
`95b41a56d0632052539e0c93d4db484033c62d4084e3df64b3012093656bb83a` and
`f4d20562989c315458800618f8e7869f6af78e9aff3de99e1c73ff2b9e09c72b`.

Release reader build took 25.30 seconds and grew from 2,184,192 to
2,217,984 bytes (+1.55%). Keep size and repeated UTF-8 validation
during JSON scans on the optimization backlog. Layout folding covers
fixed-width scalars and padding-free C records only. Derived records
here exercise strings and custom codecs. General JSON attributes,
generic records and complete source error metadata need further work.
The corpus scan improved from 124 to 134 of 247 files parsed, 2,725
functions and 647 tests. Six Blood packages have full source-test
parity on JIT. Fourteen packages, the 85% target and cross-platform
qualification remain open.

## January 1 · Blood Fuzzy, scalar folding and mutable windows

Reader `e83b0f40` parsed 6 of 12 files, saw only 143 production
functions and seven tests, and generated seven checker errors.
Independent Blood examples `696d3cb9`, `51ea0282`, `c7b8b5c8`,
`3b028698`, `2e62587a`, `a6c74d5a` and `96be4958` caught
interpolation, callback, vector, predicate, ownership and evaluation
order losses. In particular, an earlier argument was evaluated after
a row initializer even though both versions passed the checker.

Changes `fa4f79e2`, `b5791c51`, `bba011dd` and `c2a572b1` use
[Unicode 18 simple mappings](ucd18.md) and Slime `fb906586` for
[separate field windows](https://github.com/robzilla1738/slime/blob/fb9065864338a966cdb403e76313d6397f2ee42f/docs/v0.1.0/evidence/orders/Z02/field-windows.md), [mixed fields](https://github.com/robzilla1738/slime/blob/fb9065864338a966cdb403e76313d6397f2ee42f/docs/v0.1.0/evidence/orders/Z02/field-output.md),
[borrowed text rows](https://github.com/robzilla1738/slime/blob/fb9065864338a966cdb403e76313d6397f2ee42f/docs/v0.1.0/evidence/orders/Z02/text-rows.md) and [argument reads](https://github.com/robzilla1738/slime/blob/fb9065864338a966cdb403e76313d6397f2ee42f/docs/v0.1.0/evidence/orders/Z02/ordered-reads.md).
The compiler changes are on the coordinated integration stack.
The machine ran macOS 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8 and
Blood 0.0.27. Set `ENGINE_TREE` to the Slime compiler checkout,
`BLOOD_SRC` to the Blood source checkout, `BLOOD_BIN` to the native
compiler and `OUT` to a fresh directory.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked -p slime-cli)
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --release --offline --locked -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
cargo build --offline --locked --release -p slime-port
export PORT="${CARGO_TARGET_DIR:-$PWD/target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/fuzzy" && "$BLOOD_BIN" test --offline) >"$OUT/fuzzy.native" 2>&1
tail -1 "$OUT/fuzzy.native"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$ENGINE_TREE/target/release/slime" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
python3 - "$OUT/ports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for key in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(key, sum(r[key] for r in reports))
r = json.loads((root / "fuzzy.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == r["prod_fns_total"] == 246
assert r["test_fns_clean"] == r["test_fns_total"] == 58
assert r["comments_total"] == r["comments_emitted"] == 389
PY
"$SLIME_BIN" test "$OUT/ports/fuzzy" --backend vm --no-record --offline --filter "escaped tokens" --filter "signed 16-bit" --filter "raw bytes match" --filter "anchored spans" >"$OUT/vmtest" 2>&1
"$SLIME_BIN" test "$OUT/ports/fuzzy" --backend jit --no-record --offline --jobs 2 >"$OUT/jit.log" 2>&1
tail -1 "$OUT/vmtest"
tail -1 "$OUT/jit.log"
"$ENGINE_TREE/target/release/slime" test "$OUT/ports/decimal" --offline --backend vm --no-record --filter 'text, scientific' --filter 'zero heap'
"$ENGINE_TREE/target/release/slime" test "$OUT/ports/rational" --offline --backend vm --no-record --filter 'round_bigint and' --filter 'comparisons'
wc -c "$PORT" "$OUT/ports/fuzzy/src/dp.slime"
shasum -a 256 "$OUT/fuzzy.native" "$OUT/vmtest" "$OUT/jit.log" "$OUT/ports/fuzzy/src/dp.slime"
```

All 12 files (8,096 source lines), 246 production functions, 58
tests and 389 comments translated without manual edits. Native Blood
and Slime JIT passed all 58 including eight cases per seeded test.
This covers malformed UTF-8, Unicode 18, scoring against exhaustive
path enumeration, all lane widths and the unchanged allocation limits.
JIT took 69.49 seconds including 25.69 seconds of compilation and 4.69
seconds running the tests. Four focused VM cases passed in 36.65
seconds, including the 23-byte inline string budget. All 30 linked
Blood checks, strict Clippy, two Decimal and two Rational checks passed.
The debug and release readers generated identical 537,914-byte modules.

SHA-256 in command order was
`903ac4b4846ff019016ca4945c257e08ebb1ee56546c430e0aac2b4f5c4f988d`,
`ab53ce12fac0258600376dfe67d3b4176774d2ad82ec527553b4daea7e238ea0`,
`9f23901144b91c630a6620a3cb9d56c0e0d223f12a262ecc51c9b62455e92c4e` and
`6630505972a66e1cee595d3c4ebe51898ccd25561df0335c453de5b358439c79`.

The release reader built in 22.33 seconds and grew from 2,217,984
to 2,340,336 bytes (+5.52%). Track reader size, scalarized lane
performance and construction of temporary string descriptor vectors
for optimization. Counted range exhaustion is supported. Other
value-producing iterators still need work. The corpus scan now parses
143 of 247 files (previously 134), covering 2,863 functions and 723
tests. Seven packages have passed all their pinned tests on JIT.
Thirteen packages, the full 85% target and cross-platform qualification
are outstanding.

## January 1 · Blood CBOR, streaming callbacks and mutable fields

Reader d1241c69 parsed 4 of 10 files, found 88 functions, 162 comments
and no tests, and emitted a package with 57 checker diagnostics. Independent
controls 1bbff049, 7b6ef342, 4c4cbc18, 984e79f7 and 9b4cff16 cover view
origins, callback order, early returns in fallible blocks, checked writes,
network byte order, derived text, sorting and disjoint field accesses.
ab3314e1 gives two new fixtures distinct scratch directories when running
in parallel. Changes b0cded8c, 37f924e4, a69989bc and 7e68d3e7 brought the
original suite to 47/48.

The last failure was the split UTF-8 sequence in an indefinite string.
Slime reports where the invalid sequence begins. Blood reports the
rejected continuation or the first missing byte. Control b610bbbb failed
on truncation. Fix 9275f067 uses Slime's strict stream decoder at the
error boundary, preserving the normal zero-copy validation path.

Use the engine tree at 61396d9a with [read-only projections](box-reads.md),
[allocation counters](heap-bytes.md) and [mutable slice sorting](window-sort.md).
Set ENGINE_TREE, BLOOD_SRC, BLOOD_BIN and OUT as in the Fuzzy proof.
Darwin 27.3 arm64, Rust 1.100.1, Clang 23.1.8 and Blood 0.0.27.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked -p slime-cli)
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked --release -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --offline --locked -p slime-port
cargo build --offline --locked --release -p slime-port
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/cbor" && "$BLOOD_BIN" test --offline) >"$OUT/cbor.native" 2>&1
"${CARGO_TARGET_DIR:-target}/debug/slime-port" pkg blood "$OUT/source/pkg/cbor" -o "$OUT/debug" --json >"$OUT/debug.json"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$ENGINE_TREE/target/release/slime" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
cmp "$OUT/debug/src/cbor_tests.slime" "$OUT/ports/cbor/src/cbor_tests.slime"
python3 - "$OUT/ports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for key in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(key, sum(r[key] for r in reports))
r = json.loads((root / "cbor.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == r["prod_fns_total"] == 311
assert r["test_fns_clean"] == r["test_fns_total"] == 48
assert r["comments_total"] == r["comments_emitted"] == 683
PY
"$SLIME_BIN" test "$OUT/ports/cbor" --offline --no-record --backend vm --filter 'Doc indefinite strings' --filter 'RFC 8949 Appendix A: unsigned' --filter 'Encoder and Decoder typed' --filter 'Doc.encode and encode_deterministic preallocate' --filter 'zero heap allocations verified' >"$OUT/cbor.vm" 2>&1
"$ENGINE_TREE/target/release/slime" test "$OUT/ports/cbor" --backend jit --jobs 2 --offline --no-record >"$OUT/cbor.jit" 2>&1
wc -c "$PORT" "$OUT/ports/cbor/src/cbor_tests.slime"
shasum -a 256 "$OUT/cbor.native" "$OUT/ports/cbor/src/cbor_tests.slime" "$OUT/cbor.vm" "$OUT/cbor.jit"
```

Native Blood and Slime JIT each passed all 48 original tests, including
the 65,536 half-float round trips, canonical key sorting, malformed
sequences, depth limits, scratch cleanup and both exact allocation
budgets. JIT took 10.26 seconds overall, 3.26 seconds compiling and
6.66 seconds executing. All five selected VM tests passed in 1.67
seconds. Debug and release readers emitted identical 420,581-byte
modules. The 36 linked Blood checks and strict reader Clippy passed.

SHA-256 in command order was
`874f533a8f0a139e622e1445a2eb882ba69f16d7da0e66b0f8c17a4f5dd7ba6a`,
`456a28f7610e62f8a66fbad57752767097e216a72a7e0d82bc224fa98fb038f3`,
`ec5194341f11675aba02b7c6a285113cd0db65daa86c4e3ffeba70e952a1de1c` and
`5a3ffce101efd333d22495253509867aaa9949f448fc169e4407ab7fcc9c1993`.

The optimized reader built in 22.46 seconds and grew from 2,340,336
to 2,396,128 bytes (+2.38%). Track reader size and large deterministic
map cleanup time for qualification. Scope here is valid Blood source.
Narrow private mutable-method calls require a statically identifiable
single receiver field. This pass does not handle arbitrary combinations
of fields and side effects. Whole-corpus parsing is now 164/247 files,
3,473 functions and 843 tests. Eight packages have passed the full
native and JIT suites. Twelve packages, the corpus target and release
qualification remain open.

## January 1 · Blood MessagePack, checked borrowed payloads and bounded recursion

At 464d5698, seven of the thirteen source files parsed, 202 functions and
21 tests translated cleanly, and the compiler reported 235 diagnostics.
Proofs ebd0100d, dab22597 and 1a091b68 cover borrowed events, slice layout,
byte decoding, callbacks and the external benchmark driver. The layout
oracle uses the pinned 64-bit Blood ABI, including the distinction between
default field alignment ordering and explicit C representation.

8573c769 translates the cursor, wire and event operations. 90cb1938 and
bfb977a5 address a move from indexed storage and the evaluation order of
receiver-dependent arguments. 2b9ffa38 and 01534701 preserve signed output
widths and honor an always-inline callee when a wrapper forwards an identical
signature and arguments. The 129-container test stays within the original
VM depth limit. The seeded round trip exposed stale inline string bytes
after a spill. a079d8f8 and ba257403 cover equality across append histories,
including allocation-free short labels. All source budgets are intact.

Use the same environment as the CBOR proof, ENGINE_TREE at fdc7c32e and
JIT_TREE at 0928223d. Both include the aggregate coercion and comparison
work in [the constructor proof](enum-slices.md). The latter also includes
bounded Cranelift frame placement for recursive decoders. The host was
macOS 27.3.1 arm64, Rust 1.100.1, LLVM 23.1.8 and Blood 0.0.27.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$JIT_TREE" && CARGO_TARGET_DIR="$JIT_TREE/target" cargo build --offline --locked -p slime-cli)
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked --release -p slime-cli)
export SLIME_BIN="$JIT_TREE/target/debug/slime"
cargo build --offline --locked -p slime-port
cargo build --offline --locked --release -p slime-port
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/msgpack" && "$BLOOD_BIN" test --offline) >"$OUT/msgpack.native" 2>&1
"${CARGO_TARGET_DIR:-target}/debug/slime-port" pkg blood "$OUT/source/pkg/msgpack" -o "$OUT/debug" --json >"$OUT/debug.json"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$ENGINE_TREE/target/release/slime" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
cmp "$OUT/debug/src/bench_tests.slime" "$OUT/ports/msgpack/src/bench_tests.slime"
python3 - "$OUT/ports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for key in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(key, sum(r[key] for r in reports))
r = json.loads((root / "msgpack.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == 304 and r["test_fns_clean"] == 92
assert r["comments_emitted"] == r["comments_total"] == 465
PY
"$ENGINE_TREE/target/release/slime" test "$OUT/ports/msgpack" --backend vm --offline --no-record >"$OUT/msgpack.vm" 2>&1
"$JIT_TREE/target/debug/slime" test "$OUT/ports/msgpack" --backend jit --jobs 2 --offline --no-record >"$OUT/msgpack.jit" 2>&1
wc -c "$PORT" "$OUT/ports/msgpack/src/bench_tests.slime"
shasum -a 256 "$OUT/msgpack.native" "$OUT/ports/msgpack/src/bench_tests.slime" "$OUT/msgpack.vm" "$OUT/msgpack.jit"
```

Native Blood, the Slime VM and Slime JIT each passed all 92 original tests
without exclusions. VM took 2.43 seconds. JIT took 21.93 seconds including
21.33 seconds compiling. The earlier implementation passed 81 in JIT.
The linked suite passed 43 cases and strict reader Clippy passed. Both
reader profiles emitted the same 355,769-byte module. SHA-256 in command
order was
`8dc7b04e7f5315c7faf4227bd21199be9454f1b189535b2c9ec6a871704f1410`,
`b3b8bcde6fd3f8fcd0aecb5ff375eca0b47dda9c1039e7ba9e97411da99e6d02`,
`923e030e74d4111d541f1d6e7434bf177996e3306d05600e9554a48d4e8ebde5` and
`305574cd4da49b7938ffe5aefec130da17e4e542e1369b2dc0ca770f978940a8`.

The release reader took 23.63 seconds to build and grew from 2,396,128
to 2,477,008 bytes (+3.38%). Size qualification remains open. The pinned
Blood scan now parses 178 of 247 files, finding 3,775 functions and
1,019 tests. Nine packages have passed their native and JIT suites.
Eleven remain open. The forwarding optimization requires identical
parameter bindings, effects and return types. It does not implement
arbitrary inlining or qualify runtime performance.

## January 1 · Blood Graph and generic adjacency

The previous reader at 9261aba5 parsed 8 of 11 files and identified
218 functions. The native oracle passed 57 tests. Proofs 7a1a7bf0,
0e10a275, 08b83e22, b0003632, 449e63c6, 168ebea5, 6b6c115e,
3d4b9855, cbb78c44, 1a14dbbd and 9a232dcf cover generic dispatch,
private records, searches, slot replacement, borrowed reads, cursor
writeback and storable units. The first full JIT run at 88c82205 passed
56 tests. A conditional empty vector allocated on a zero-budget path.
08895e8a reproduced it independently. eaef4858 carries the expected
result type through branch bodies, preserving the empty storage path.

Use ENGINE_TREE at e5ac3e84, including generic trait arguments, Clone,
scalar view reads, indexed let-else and inferred mutable reborrows.
BLOOD_SRC is the upstream checkout and BLOOD_BIN the 0.0.27 executable.
OUT is a fresh output directory. Host macOS 27.3.1 arm64, Rust 1.100.1,
LLVM 23.1.8, Python 3.15.3.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked -p slime-cli)
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked --release -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --offline --locked -p slime-port
cargo build --offline --locked --release -p slime-port
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/graph" && "$BLOOD_BIN" test --offline) >"$OUT/graph.native" 2>&1
"${CARGO_TARGET_DIR:-target}/debug/slime-port" pkg blood "$OUT/source/pkg/graph" -o "$OUT/debug" --json >"$OUT/debug.json"
export SLIME_BIN="$ENGINE_TREE/target/release/slime"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
cmp "$OUT/debug/src/bellman_ford_tests.slime" "$OUT/ports/graph/src/bellman_ford_tests.slime"
python3 - "$OUT/ports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for key in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(key, sum(r[key] for r in reports))
r = json.loads((root / "graph.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["prod_fns_clean"] == r["prod_fns_total"] == 516
assert r["test_fns_clean"] == r["test_fns_total"] == 57
assert r["comments_emitted"] == r["comments_total"] == 435
assert r["result_conversions"] == 209
PY
"$SLIME_BIN" test "$OUT/ports/graph" --backend jit --jobs 2 --offline --no-record >"$OUT/graph.jit" 2>&1
"$SLIME_BIN" test "$OUT/ports/graph" --backend vm --offline --no-record --filter 'Overflow is reported only' --filter 'CSR neighbor' --filter 'crosses active' >"$OUT/graph.vm" 2>&1
wc -c "$PORT" "$OUT/ports/graph/src/bellman_ford_tests.slime"
shasum -a 256 "$OUT/graph.native" "$OUT/ports/graph/src/bellman_ford_tests.slime" "$OUT/graph.jit" "$OUT/graph.vm"
```

All 57 original tests passed in native Blood and Slime JIT, including
seeded integer and floating path oracles, storage limits, linked mutations
and the 50,000-node traversal. JIT took 7.52 seconds including 5.78 seconds
of compilation. Three targeted VM cases passed in 0.41 seconds. The 54
linked tests before the final allocation repair passed, then the dedicated
55th control passed. Strict reader Clippy passed. Both reader profiles
emitted the same 397,756-byte module. SHA-256 in command order was
`eadf09446e9089c82e62a16719880f6e894fe39e751617a9d0cf4639ed5882c7`,
`79f0f7f9aa4b75d50cc9f6e0e549c83cd2c5a7ff5d27dfcef781d4a175c1d822`,
`f04cadc81242e1d36fbf4b9a2ca16172bea03b4708563920a92b9b2ea317fee0` and
`d4c174f2527daf6e1c4de2b0ab681dfd4e2cf629bedc85e51c8c51cb2cfb264f`.

The optimized reader rebuilt in 22.22 seconds and grew from 2,477,008 to
2,550,064 bytes (+2.95%). Size qualification remains open. The scan
parsed 192 of 247 files and identified 4,460 functions and 1,019 tests.
Ten pinned Blood packages now have native and JIT proof. Ten remain open.
The writable cursor pass handles private single-slice sinks and separate
scalar state linked to one stable range. Escaping cursors and arbitrary
public records with multiple mutable fields remain outside that proof.

## January 1 · Blood Bitmap and packed comparison masks

Reader 1ef1b007 discovered all 26 tests but the package produced six
syntax diagnostics. The native source passed 26/26 on Blood 0.0.27.
Proofs fde91a61, b252eda1, 5b4346f0, 84d0803d, eb9efff3, b51cb367
and 0b5ccc1d cover callback failure propagation, high mask bits, canonical
words, overlapping typed moves, sort windows, nested owned arms and
SIMD reductions. Reader 7153e225 includes the seven changes. On
9e628308 the translated decoder still failed the original 128 KiB
allocation ceiling. The [compact buffer change](buffer-layout.md)
retained the capacity and allocation checks and brought that case
under the ceiling.

On macOS arm64, Rust 1.100.1 and LLVM 23.1.8. Use the Blood checkout
for BLOOD_SRC, its 0.0.27 compiler for BLOOD_BIN, a clean output folder
for OUT and the compiler tree at a729235a for ENGINE_TREE. The complete
JIT run used this compact layout before the final debug metadata,
typed capability and handle validation adjustments. The final engine
ran the 20-package scan and the targeted VM proof.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --offline --locked -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --offline --locked -p slime-port
cargo build --offline --locked --release -p slime-port
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 LICENSE $paths | tar -x -C "$OUT/source"
(cd "$OUT/source/pkg/bitmap" && "$BLOOD_BIN" test --offline) >"$OUT/bitmap.native" 2>&1
"${CARGO_TARGET_DIR:-target}/debug/slime-port" pkg blood "$OUT/source/pkg/bitmap" -o "$OUT/debug" --json >"$OUT/debug.json"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
cmp "$OUT/debug/src/container.slime" "$OUT/ports/bitmap/src/container.slime"
python3 - "$OUT/ports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
reports = [json.loads(p.read_text()) for p in root.glob("*.json")]
assert len(reports) == 20
for key in ("files_total", "parse_errors", "prod_fns_total", "test_fns_total"):
    print(key, sum(r[key] for r in reports))
r = json.loads((root / "bitmap.json").read_text())
assert r["parse_errors"] == r["obligations_count"] == 0 and not r["diag_counts"]
assert r["files_total"] == 14 and r["prod_fns_clean"] == r["prod_fns_total"] == 299
assert r["test_fns_clean"] == r["test_fns_total"] == 26
assert r["comments_emitted"] == r["comments_total"] == 524
assert r["result_conversions"] == 14
PY
"$SLIME_BIN" test "$OUT/ports/bitmap" --backend jit --jobs 2 --offline --no-record >"$OUT/bitmap.jit" 2>&1
"$SLIME_BIN" test "$OUT/ports/bitmap" --backend vm --offline --no-record --filter 'caps preallocation' --filter 'golden portable byte vectors' --filter 'from_bitset and to_bitset' >"$OUT/bitmap.vm" 2>&1
wc -c "$PORT" "$OUT/ports/bitmap/src/container.slime"
shasum -a 256 "$OUT/bitmap.native" "$OUT/ports/bitmap/src/container.slime" "$OUT/bitmap.jit" "$OUT/bitmap.vm"
```

All 26 original tests passed on JIT, including both widths of the
portable format, CRoaring golden bytes, allocation limits, the complete
container algebra matrix and the seeded oracle. JIT took 56.89 s
including 26.08 s compilation. The three selected VM cases passed in
1.37 s. The two profiles emitted identical 389,430-byte modules.
The 62 linked Blood checks passed against the debug compiler before
the compact layout change. Strict reader lint passed. SHA-256 digests
in command order were
`c27bfdde1daa730319777e25b2fdc6940d8caa84d3474d40d788f5d78e54f9e5`,
`bd60b0d6c592d2ea8824957686c84c89dd01205c9405c9ffa7ae90399014bce4`,
`3e29f8aaaafdff0994e9e432df1c141d28c5fc14febd448de70347046a083916` and
`d866af0e3c091854a2e7c2160ec12e76c133cc2ce066795075b5bbe9b9e689e9`.

The optimized reader rebuilt in 25.59 s and grew from 2,550,064 to
2,586,368 bytes (+1.42%). Size qualification remains open. The scan
parsed 192 of 247 files and identified 4,460 functions and 1,019 tests.
Eleven pinned packages now have native Blood and Slime JIT proof. CSV,
Diff, JSON-RPC, JWT, k-means, KV, Log, Math and Merkle remain open.
Packed operations use scalar Slime loops. Performance and native
vectorization have not been qualified.

## January 1 · Blood Diff, generated tests and scalar property campaigns

Reader `14de1fec` builds on `b5f7c396`. The latter lost an entire test
file at an assertion followed by alternatives, omitted a generated
property and produced 11 parser errors. With this change all 23 Diff
files translate. That restores 41 more functions and 28 tests for
359 functions and 150 tests. All 852 comments were retained.

This slice adds conditional range bounds, raw identifiers, list
comprehensions, vector edits, byte search, scalar arithmetic and
32-lane ASCII transforms. Runtime counters wrap early returns. The VM
observes actual executed steps at return. Four compiled step limits
in the package remain explicit review obligations. A return check
cannot interrupt a diverging callee.

The property probe `875ddd89` requires the zero probe and all twelve
subsequent SplitMix inputs including biased edges. The last-draw
negative control fails only on trial 13. Probe `b8283b92` captures
21 successful trials, one falsifying trial, 14 shrink steps and one
final tracing replay against the pinned verify library. Both VM and
JIT produced the same 37 calls and rolling trace
`9175259178303411586`. Incorrect operation and failure-kind filters
each fail their translated test. Fresh scalar tape campaigns support
offset recording, bounded replay, drift repair, deletion, zero,
halving, scan, and a final traced witness. Explicit token inputs,
collection marks, fiber scheduling, and other verify APIs remain
outside this path.

Reproduction on Apple silicon, macOS 27.3.1, Rust 1.100.1 and Blood
0.0.27 uses compiler tree `63f4c9c9`, pinned upstream repository
`BLOOD_SRC`, an absolute `BLOOD_BIN` and an empty `OUT`. Keep the
reader target separate from the compiler target.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --locked --offline --release -p slime-port
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports" "$OUT/campaign/pkg/campaign"
pin=b3b3ac58df3326d9992321c99a4e23195970d8d3
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive "$pin" LICENSE $paths pkg/verify | tar -x -C "$OUT/source"
echo 'Workspace { members:["pkg/diff","pkg/verify"] }' > "$OUT/source/workspace.blood"
(cd "$OUT/source" && "$BLOOD_BIN" test pkg/diff --offline) >"$OUT/diff.native" 2>&1
(cd "$OUT/source" && "$BLOOD_BIN" test pkg/diff --offline --engine native) >"$OUT/native.engine" 2>&1
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/verify | tar -x -C "$OUT/campaign"
echo 'Workspace { members:["pkg/campaign","pkg/verify"] }' > "$OUT/campaign/workspace.blood"
echo 'Package { name:"campaign", src:".", caps:[], deps:[Dep { name:"verify" }] }' > "$OUT/campaign/pkg/campaign/package.blood"
python3 - "$OUT/campaign/pkg/campaign/campaign.blood" <<'PY'
import sys
from pathlib import Path
s = Path("crates/slime-port/tests/z02_linked_packages.rs").read_text()
source = s.split('fn blood_verify_campaign()', 1)[1].split('r#"', 1)[1].split('"#;', 1)[0]
Path(sys.argv[1]).write_text(source)
PY
(cd "$OUT/campaign" && "$BLOOD_BIN" test pkg/campaign --offline) >"$OUT/verify.log" 2>&1
for case in campaign generated_draws record_draws mask_operations; do
    file=$(find "${CARGO_TARGET_DIR:-target}/tmp" -name "$case.slime" -print0 | xargs -0 ls -t | head -1)
    "$SLIME_BIN" test "$file" --backend jit --no-record
done
for src in "$OUT/source/pkg/"*; do
    if [ "$(basename "$src")" = verify ]; then continue; fi
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
wc -c "$PORT" "$OUT/ports/diff/src/align.slime"
shasum -a 256 "$OUT/diff.native" "$OUT/native.engine" "$OUT/ports/diff/src/align.slime" "$OUT/verify.log"
```

Blood default execution passed 149 and refused one due to its VM
step budget. Forced native execution passed 148 and refused both
campaigns that depend on fiber scheduling. No cap changed. The
reader passed 75 linked tests in 19.50 s and one additional
comprehension shadowing control in 1.77 s. Strict lint passed.
The four focused JIT tests passed. The optimized build took 25.04 s
and grew from 2,586,368 to 2,620,720 bytes (+1.33%). Qualification
remains open. SHA-256 digests in command order were
`da624e6452dda6a63734905d1108d213639dd7300189b00d864c71d00977279a`,
`fef75ea0b49f459e4096d1a2ab751586c123867d9228aac3e3e015dce3ea4563`,
`fa029f0b6d458bd918c72196e9dbf681330417dfc5819b76787f9038b9644108` and
`5a936ed1cb1c3225467947d2fd901078a0089449ce6264eddfd80c35dc3f0ec6`.

The 672,336-byte translated module reaches type checking and still
has 123 diagnostics including text ownership and search, variant
construction, mutable writers, typed handles and view lifetimes.
Diff remains open pending those repairs and whole-package execution.
Across 20 pinned packages the scan parsed 195 of 247 files, identified
4,550 functions and 1,071 tests, and retained all eleven previously
clean package checks.

### Signed comprehension review

The independent `-120i8..120i8` case exposed an overflow in capacity
calculation before a single item could be generated. Probe `db86abf9`
also failed on a 253-element span. Repair `e08014d3` splits a signed
range at minus one and widens both nonnegative distances before
summing in index width, keeping exact capacity and single evaluation.
The new linked control passes in 1.72 s, including all-negative and
reversed ranges. The reviewer's fixture passed VM and JIT on
`20c630e8` in 17.79 and 31.61 ms respectively. Reader lint passed.
`REVIEW` names the independent reviewer tree.

```sh
cargo test --locked --offline -p slime-port --test z02_linked_packages blood_signed_spans
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --offline --locked -p slime-port
"${CARGO_TARGET_DIR:-target}/debug/slime-port" file "$REVIEW/crates/slime-port/tests/review_ranges.blood" -o "$OUT/review.slime" --json
for b in vm jit; do "$SLIME_BIN" test "$OUT/review.slime" --no-record --backend "$b"; done
```

## January 1 · Whole Diff package execution

Reader `2c879a23`, optimized Slime `3fc6c340`, Blood 0.0.27, Rust 1.100.1,
LLVM 23.1.8 and Darwin arm64 27.3. Use the MIT-licensed source tree
and manifest from the preceding Diff section. The package's own manifest
does not restate the repository license. Set `ENGINE_TREE` to a clean
checkout of the indicated Slime revision and `OUT` to a scratch directory.

The previous port had 123 diagnostics. The reader now preserves UTF-8
ownership and spills, typed shared handles with deferred return on
success and failure, enum constructors, slice origins, scoped generic
dispatch and dependent reads before moves or loans. It emits synchronous
step caps, retaining a review obligation when worker execution may cross
the limit's scope. The [Unicode 18 data](graphemes.md) supports byte
boundaries and cell widths. Both local engines of Blood 0.0.27 and the
tagged source at `635fdfc3` count Thai กำ as one cell. The newer package
source revision widens Thai and Lao sequences in its standard library.
The comparison pins the actual executable's behavior.

The first translated run passed 149 of 150. Repeated prefixes exhausted
the original edit search step allowance. Probe `0e388290` trapped in VM
and JIT with a 503-byte needle. The two-way search now uses a critical
factorization and retains the known overlapping prefix. The same budget
and no-allocation check pass. Every binary 8-byte window against every
binary pattern of length 0 through 5 matched a direct reference on each
of VM, JIT, native and Wasm (16,128 comparisons per engine). A corpus
scan exposed incorrect implicit origins for borrowed methods on Copy
records. Probe `2bf3572d` and MessagePack pass after `7d1b3569`.

```sh
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline --release -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/release/slime"
cargo build --locked --offline --release -p slime-port
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port --test z02_linked_packages blood_
cargo test --locked --offline -p slime-port --test z02_function_caps
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/ports"
pin=b3b3ac58df3326d9992321c99a4e23195970d8d3
paths=$(python3 -c 'import json; print(" ".join(x["path"] for x in json.load(open("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json"))["blood"]))')
git -C "$BLOOD_SRC" archive "$pin" LICENSE $paths | tar -x -C "$OUT/source"
for src in "$OUT/source/pkg/"*; do
    dst="$OUT/ports/$(basename "$src")"
    "$PORT" pkg blood "$src" -o "$dst" --json >"$dst.json"
    "$SLIME_BIN" check "$dst" --json >"$dst.check" || echo "incomplete $dst"
done
for p in diff msgpack; do
    "$SLIME_BIN" test "$OUT/ports/$p" --backend jit --no-record --json --jobs 2 >"$OUT/$p.jit"
done
cat crates/slime-port/src/blood/emit/scan.slime crates/slime-port/tests/byte_windows.slime >"$OUT/windows.slime"
for b in vm jit native; do "$SLIME_BIN" run "$OUT/windows.slime" --no-record --backend "$b" --json; done
"$SLIME_BIN" build "$OUT/windows.slime" --target wasm -o "$OUT/windows-wasm"
node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports; if(api.main() || new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true)) process.exit(1)' "$OUT/windows-wasm/windows.wasm"
wc -c "$PORT" "$OUT/ports/diff/src/align.slime"
shasum -a 256 "$OUT/ports/diff/src/align.slime" "$OUT/diff.jit" "$OUT/msgpack.jit"
```

Diff translated all 23 files, 359 functions, 150 tests and 852 comments
with zero outstanding reader obligations. All 150 JIT tests passed in
38.17 s, including both generated property campaigns. The upstream runs
above produced 149 default and 148 forced-native verdicts. The quadratic
oracle crossing the sparse trace threshold still lacks a Blood verdict.
MessagePack passed 92/92 in 4.81 s. The 92 linked Blood checks passed in
54.30 s, both step-cap checks passed and strict lint passed. The release
reader built in 21.39 s and grew from 2,620,720 to 2,707,552 bytes
(+3.31%). Size qualification stays open. The twenty-package comparison
now has 12 clean package checks. CSV, JSON-RPC, JWT, k-means, KV, log,
math and Merkle remain incomplete. Full Z02 qualification remains open.

The translated Diff module was 724,140 bytes. SHA-256 values in command
order (raw JIT reports include run-specific paths and durations) were
`847ae06d90c94f8db2ac48d00c6fc359f3f8a91fabb2e340b8e5e78b14efa833`,
`c02af90c9bd348bc1b98486105628c56ef12f4b2a7a74c0ba3e27b2805e73cd5` and
`82c0c829901c94e1a250d500f9a7a9dc5a24e460cc5423dae4577d14abe5ed43`.

## CSV records, streaming and projections

The reader at `7c6dc499` parsed all thirteen source files but the first
compiler diagnostic was E0321 at SHIFTED. Control `9da916a5` captures
the loop and dependent constants. Local mutation now happens inside
comptime. The next failures included mixed-size byte and text rows
without persistent storage, bit boundaries, mutable ranges selected by
a branch, early visitor failures and whole-owner writes during a sibling
loan. Controls `4ab996c2` and `f1f115c0` isolate sibling writes and
escaping failures. `3df378f7` checks explicit trait selection on both
a record and a vector. `fce9ac01` and `61484986` distinguish repeated
field reads from returning an owned payload. The latter also restored
the Rational package after an intermediate change borrowed owned results.

Reader `5cf7bec9` projects mutable fields only after proving the uses
through private helpers. It preserves full signatures and avoids copying
the owner. Inline visitors propagate the concrete caller error and stop
before the next element. The compiler includes the separate
[fill](window-fill.md) and [reborrow](nested-windows.md) fixes.

On macOS arm64 27.3.1, Rust 1.100.1 and LLVM 23.1.8, Blood 0.0.27
reported 74 passed, zero skipped and zero refused in 11.07 s. The
translated CSV module retained 303 functions, 74 tests and 317 comments
with zero reader diagnostics. All 74 JIT tests executed and passed with
zero reuse in 147.75 s using the debug CLI from `5e44e3c0`. The reader
passed strict lint. The linked test run passed all 104 then-current Blood
fixtures in 50.00 s. Both field controls passed after the last fixture
was added. The release reader built in 26.54 s, growing from 2,707,552
to 2,767,424 bytes (+2.21%). Release size and speed remain open.

Use a local Blood source clone, the Blood executable, a fresh output
directory and a separate compiler checkout containing the fixes above.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --locked --offline --release -p slime-port
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/orig"
pin=b3b3ac58df3326d9992321c99a4e23195970d8d3
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/csv | tar -x -C "$OUT/source"
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/csv | tar -x -C "$OUT/orig"
(cd "$OUT/orig/pkg/csv" && "$BLOOD_BIN" test --offline) >"$OUT/native" 2>&1
"$PORT" pkg blood "$OUT/source/pkg/csv" -o "$OUT/csv" --json >"$OUT/csv.json"
"$SLIME_BIN" test "$OUT/csv" --backend jit --no-record --json --jobs 2 >"$OUT/csv.jit"
wc -c "$PORT" "$OUT/csv/src/count.slime"
shasum -a 256 "$OUT/csv/src/count.slime" "$OUT/native" "$OUT/csv.jit"
```

The translated source is 483,390 bytes. In command order the hashes are
`00619e7bd54febff0de27b14825f3523d6ea829dbfafed9e9fe2f1f10694173a`,
`1bb28669912d62d35d21ee027267793a0b7aff47e227bce02235b41878507ba7` and
`76467a7925b39f768a3a6c13466623ce8c25d1c4a5595370f19ce62ecdbba2f7`.
Raw reports include run-specific values. Repeating the twenty-package
comparison above and rechecking changed modules now gives thirteen clean
package checks. JSON-RPC, JWT, k-means, KV, log, math and Merkle remain
incomplete. This is implementation evidence and leaves qualification open.

## K-means on the worker pool

Reader `a229ac7f` on compiler `5a09435f` checks all nine source files at
the same pin. Before this slice only five files parsed. All 218 production
functions, 77 tests and 257 comments now translate with no diagnostics.
The source requires Tasks. The importer emits a lexical pool provider and
disjoint parallel work, retaining Sync and Send bounds. A callback that
shares data between rows still produces a review obligation. This slice
also adds simultaneous loop updates, typed callbacks, a four-way heap,
ordered SIMD reductions, fused f32 rounding, non-consuming row reads and
[static trait dispatch](static-bound.md). Source operations and negative
controls are exercised in the linked tests. SIMD lane semantics do not
establish a hardware speedup.

On macOS 27.3.1 arm64 with Rust 1.100.1 and LLVM 23.1.8, Blood 0.0.27
reported 77/77, zero skipped and zero refused in 30.57 s. The debug
compiler JIT executed and passed all 77 in 38.93 s, zero reused. All
118 linked Blood fixtures passed in 44.40 s. Strict reader lint passed.
The release reader built in 26.77 s, growing from 2,767,424 to 2,823,136
bytes (+2.01%). Size and speed qualification remain open. Debug and
release readers emitted the same 290,874 bytes for engine.slime.

Use the same environment as CSV with a fresh output directory and
the compiler tree above.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --locked --offline --release -p slime-port
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/orig"
pin=b3b3ac58df3326d9992321c99a4e23195970d8d3
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/kmeans | tar -x -C "$OUT/source"
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/kmeans | tar -x -C "$OUT/orig"
(cd "$OUT/orig/pkg/kmeans" && "$BLOOD_BIN" test --offline) >"$OUT/native" 2>&1
"$PORT" pkg blood "$OUT/source/pkg/kmeans" -o "$OUT/kmeans" --json >"$OUT/kmeans.json"
"$SLIME_BIN" check "$OUT/kmeans" --json
"$SLIME_BIN" test "$OUT/kmeans" --backend jit --no-record --json --jobs 2 >"$OUT/kmeans.jit"
wc -c "$PORT" "$OUT/kmeans/src/engine.slime"
shasum -a 256 "$OUT/kmeans/src/engine.slime" "$OUT/native" "$OUT/kmeans.jit"
```

Source and run reports in command order have SHA-256
`3cf5ce965bb4ab40b5dfdf365b29fc48dd13fece38b83b4c0d9f67118703ab28`,
`e4bff2af9b1e8ebc061d5e5e77ca9643c3c5858a06c5eaa6df4d1842e78d8019` and
`707a63410582f26dc85de89e664c80b6b6c0e0b2679e235217fbac3dcf30c468`.
The aggregate implementation count is fourteen, including the thirteen
previously checked packages. JSON-RPC, JWT, KV, log, math and Merkle
remain incomplete. Full qualification is separate.

## Merkle tree construction and proof verification

Reader `916f0675` and Slime `0d420951` translated all four files, 83
production functions, 27 tests and 311 comments. The previous reader
lacked the digest bindings, typed record cloning and fallible stores.
The importer uses the bundled [BLAKE3](blake3.md) and [SHA-256](sha-context.md)
implementations. Source digest equality uses the standard constant-time
byte comparison with the original equal-length precondition. Derived
comparisons of vectors honor element equality. Linked cases check
streaming, clearing, malformed hex offsets, prefix writes, independent
record clones, preserving array annotations and checked vector updates.

On macOS 27.3.1 arm64, Rust 1.100.1 and LLVM 23.1.8, native Blood 0.0.27
passed 27/27 in 5.09 s with zero skipped or refused. Slime JIT executed
27/27 with no reuse in 18.64 s, including the allocation assertions.
The 128 linked Blood fixtures passed in 55.26 s. Strict reader lint
passed. The release reader built in 41.61 s, growing from 2,823,136 to
2,857,152 bytes (+1.20%). Both readers emitted identical 105,505-byte
source. Release costs and the bundled crypto VM step-limit gap remain
open. This does not constitute a cryptographic audit.

Use a fresh output directory and the same environment as K-means, with
the compiler checkout at the revision above.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
(cd "$ENGINE_TREE" && CARGO_TARGET_DIR="$ENGINE_TREE/target" cargo build --locked --offline -p slime-cli)
export SLIME_BIN="$ENGINE_TREE/target/debug/slime"
cargo build --locked --offline --release -p slime-port
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port --test z02_linked_packages blood_
export PORT="${CARGO_TARGET_DIR:-target}/release/slime-port"
mkdir -p "$OUT/source" "$OUT/orig"
pin=b3b3ac58df3326d9992321c99a4e23195970d8d3
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/merkle | tar -x -C "$OUT/source"
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/merkle | tar -x -C "$OUT/orig"
(cd "$OUT/orig/pkg/merkle" && "$BLOOD_BIN" test --offline) >"$OUT/native" 2>&1
"$PORT" pkg blood "$OUT/source/pkg/merkle" -o "$OUT/merkle" --json >"$OUT/merkle.json"
"$SLIME_BIN" check "$OUT/merkle" --json
"$SLIME_BIN" test "$OUT/merkle" --backend jit --no-record --json --jobs 2 >"$OUT/merkle.jit"
wc -c "$PORT" "$OUT/merkle/src/merkle.slime"
shasum -a 256 "$OUT/merkle/src/merkle.slime" "$OUT/native" "$OUT/merkle.jit"
```

SHA-256 in command order is
`2fd1fdd4276ee49e52ce19b1e31a22090679595515c1c76f7b160e595e894fb8`,
`4d16e90a96d9bfaa20a931f8650b14adc7ffb489c9fc20841f3a0c122c125c89` and
`4ef1a626c63e75232856eb0b3da623b90813f4def13ed4163f731a90f18abd43`.
The cumulative implementation count reaches fifteen. JSON-RPC, JWT, KV,
log and math have outstanding implementation work.

## JSON-RPC checkpoint, package still open

On Apple silicon macOS 27.3.1 with Rust 1.100.1, Blood 0.0.27 and a
debug Slime CLI from 0d420951, three focused cases passed in 2.87s
including compilation. The proof commits b97a342f, 2310a473 and abe26ab6
exposed escaping borrowed keys, missing escaped key comparisons and
missing bounded string output respectively. Changes ebac1f3b, 4d3284a0
and fd5d6e51 introduce owned keys, byte lookups, surrogate-aware key
decoding, signed byte formatting and bounded JSON writes. The tests
compare with native Blood, including the exact short destination count.

With BLOOD_SRC set to a local source checkout, BLOOD_BIN and SLIME_BIN
set to those compilers and OUT an empty scratch directory, run

```sh
cargo build --offline --locked -p slime-port
export PORT="${CARGO_TARGET_DIR:-target}/debug/slime-port"
time cargo test --offline --locked -q -p slime-port --test z02_linked_packages -- blood_owned_keys blood_key_text blood_json_bytes
mkdir -p "$OUT/source" "$OUT/orig"
pin=b3b3ac58df3326d9992321c99a4e23195970d8d3
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/jsonrpc | tar -x -C "$OUT/source"
git -C "$BLOOD_SRC" archive "$pin" LICENSE pkg/jsonrpc | tar -x -C "$OUT/orig"
(cd "$OUT/orig/pkg/jsonrpc" && BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1 "$BLOOD_BIN" test --offline) >"$OUT/native" 2>&1
"$PORT" pkg blood "$OUT/source/pkg/jsonrpc" -o "$OUT/jsonrpc" --json >"$OUT/jsonrpc.json"
wc -c "$PORT" "$OUT/jsonrpc/src/client.slime"
shasum -a 256 "$OUT/native" "$OUT/jsonrpc/src/client.slime"
"$SLIME_BIN" check "$OUT/jsonrpc" --json >"$OUT/jsonrpc.check"
```

Blood passed 40/40 in 3.21s. The debug reader is 10,822,320 bytes,
generated source 292,186 bytes. SHA-256 of the Blood log and generated
source respectively was
`ac123af1c60032b9c697badffdf5e01761126c51d5107b24e2d395b28519e22c` and
`a40104ad4cee3f2f3f4a69554d2687e0f63cfeec3f6558a32cfc2e361a951fad`.
Slime still reports 130 diagnostics. All seven files parsed and the
reader marked 231/235 production functions clean, but no package parity
is claimed. Resume with strict Pull parsing, scalar Json codecs, optional
text ownership, ordinary handler identifiers, generic layouts and callback
error propagation. Keep strict surrogate rejection separate from replacement
in plain key decoding. JSON-RPC, JWT, KV, log and math remain open. No
qualification or performance comparison was run for this checkpoint.

## Review fixes, `jsonrpc` 40/40, `math` 74/74, and remaining Blood packages (`helium-z02-blood`)

See [helium-blood20.md](helium-blood20.md) for the full evidence log on
`v0.1.0/fix/helium-z02-blood` (base `63495054`, merged `jan-port25`
`3dd7559d`, reviewer adversarial suite `f7f29df3` unchanged vs `c8522768`):

- All 3 `#26` review bugs fixed (`35a6ba10`): `z02_review_helium_port25_adversarial` **6/6**, `z02_blood_parity` **1/1**, `z02_linked_packages -- blood_` **131/131**, strict Clippy **0 warnings**.
- Pre-existing `#77` failure fixed (`1a82f0d0`): `z02_w4c_multilang_parity` **4/4** (updated stale `"while true"` check to `"loop {"`).
- `jsonrpc` (`005fef30`, re-verified at `8e99af0e`): `parse_errors=0`, `prod_fns=235/235 (100.0%)`, `test_fns=40/40`, `comments=464/464`, `slime check` 0 errors, JIT **`40 passed; 0 failed`** (`32136.90 ms`), matching Blood v0.0.27 (`40/40`).
- `math` (`8e99af0e`): `parse_errors=0`, `prod_fns=879/879 (100.0%)`, `test_fns=233/234`, `comments=1045/1045`, `dmat.slime` `slime check` 0 errors, JIT **`74 passed; 0 failed`** (`12468.30 ms`), matching Blood v0.0.27 (`74/74`); sub-package `tex/layout/constructs.slime` retains `130` check errors and `5` `M_BLOOD_LAYOUT` diagnostics.
- `jwt`, `kv`, and `log` all reach `parse_errors=0` and are refused by Blood v0.0.27 itself in this standalone workspace (`crypto` dep, `verify` dep, and `std.log.OwnedField` respectively). `jwt/encode.slime` has `0` `E0108` errors; `kv/backing.slime` checks to `verify.Spec.try_linearizable` at line `17487`; `log` fails closed at `file.blood:598` (`worker requires an active Tasks provider or a declared Tasks effect`).
