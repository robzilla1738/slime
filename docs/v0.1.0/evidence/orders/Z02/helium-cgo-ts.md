# Z02 · C, Go, and TypeScript Migration Improvements — Evidence (`helium-z02-cgo`)

- **Author:** `helium-z02-cgo`
- **Branch:** `v0.1.0/fix/helium-z02-cgo`
- **Base commit:** `63495054` (`origin/v0.1.0/fix/jan-progress`)
- **Scope (strictly disjoint from `build-z02-blood`):**
  - `crates/slime-port/src/c/{parse,emit,state}.rs`, `crates/slime-port/src/c/emit/{process,storage}.rs`
  - `crates/slime-port/src/go/{parse,emit}.rs`
  - `crates/slime-port/src/ts/{lex,ast,parse,emit}.rs`
  - `crates/slime-port/tests/z02_helium_cgo_ts_parity.rs` (new test file only)
  - `docs/v0.1.0/evidence/orders/Z02/helium-cgo-ts.md`
  - Untouched: `crates/slime-port/src/blood/`, `crates/slime-port/tests/z02_linked_packages.rs`, `docs/v0.1.0/evidence/orders/Z02/README.md`, and root checkout.
- **No nerfs / no silent fallbacks / no `SLIME_PERF_OVERRIDE`.**

## Host and Toolchains

- macOS ARM64 (`arm64-apple-darwin`)
- `rustc 1.100.1 (20ddd0171 2026-11-25)`
- Homebrew `clang version 23.1.8`
- `go version go1.27.5 darwin/arm64`
- `node v26.15.1`
- `slime` built from `63495054` in isolated target dir `.slime-local/targets/helium-z02-cgo/debug/slime`

## Root-Cause Fixes Implemented

### C (`crates/slime-port/src/c/`)
- **`parse.rs`:**
  - Parse pointer stars in `typedef` declarations (e.g. `typedef char *my_cstr;` — previously dropped `*` and alias name).
  - Allow trailing commas in `enum { ... , };`.
  - Allow C99 compound literals `(struct T){ ... }` in `looks_like_cast`.
  - Preserve string/char literals inside `sizeof(...)` and format bare `sizeof <unary-expr>` tokens instead of `format!("{other:?}")`.
  - Parse nested/anonymous `struct`/`union` fields inside `parse_struct_body` while preserving `is_union` taint.
- **`emit.rs` + `emit/storage.rs`:**
  - Lower nested struct/array brace initializers via `render_init_value` (including C99 compound-literal casts and zero-fill arrays `{ 0 }`) and safe-escape field names in `record_initializer`.
  - Track top-level `enum_consts` (used in `eval_simple_int_with` supporting `|`, `&`, `^`, `~`, `>>`, `*`, `/`, checked arithmetic, `sizeof`, array dimensions, and `infer_expr_type`).
  - Expand `eval_sizeof` to evaluate expressions (`sizeof(*p)`, `sizeof(p->buf)`, `sizeof(s.inner.x)`, `sizeof(arr[0])`, `sizeof("hello")`, `sizeof('a')`, and LP64 C array parameter decay `sizeof(arr_param) == 8`), keeping `M_C_SIZEOF` honestly for `void *` deref, unions, incomplete/opaque structs, unsized arrays, `long double`, and unknown expressions.
  - Lower `(&value_record)->field` without `M_C_ADDR_OF`/`M_C_ARROW`, and lower `&s.field` / `&p->field` single nested struct borrows in `field_borrow` while enforcing `const` compatibility and conservative root-owner `M_C_ALIAS` checking.
- **`emit/process.rs` + `state.rs`:**
  - Replace hardcoded 9-entry `printf` format list with `parse_printf_spec` validated against Slime `FormatSpec` (`%[+][0][width][.prec][l|ll|z](d|i|u|x|X|f|c|s)`, width `1..=1024`, precision `0..=12`, `+` restricted to signed decimal/float, `0` restricted to numeric, `%f` defaulting to `.6`). Keeps `%p`, `%n`, `%o`, dynamic formats, arg-count mismatches, and expression-position `printf` honestly flagged with `M_C_PRINTF`.
  - Lower single-arg statement `puts(s)` -> `println(...)` and record `Console` capability in `state.rs`.

### Go (`crates/slime-port/src/go/`)
- **`parse.rs`:**
  - Support anonymous embedded pointer struct fields (`*Base`, `*pkg.Type`).
  - Allow `interface` in `parse_primary` (e.g. `case interface{}:` in type switches).
- **`emit.rs`:**
  - Skip emitting blank `const _ = iota` bindings while still advancing `iota`.
  - Fix `Expr::FuncLit`: emit valid Slime closure syntax (`|p: T| -> R { ... }` / `||{ ... }`), bind closure parameter types in `sub.local_types`, propagate `sub.cur_ret_ty`, **merge `sub.em.diagnostics`, `sub.em.obligations`, `sub.em.uses_trusted`, `sub.em.capabilities`, `sub.helpers`, `sub.uses_lowercase`, and `sub.imported_members` back into `self`** (fixes silent diagnostic drop bug inside closures!), and lower pure non-mutating single/void-return typed closures cleanly while keeping `M_GO_CLOSURE` for mutating captures, unsupported signatures, or inner diagnostics.
  - Lower immediately-invoked Go closure literals `(func(a, b int64) int64 { ... })(6, 7)` by binding to a local `_go_fn_<line>` before calling with typed arguments (Slime rejects direct `(|| {...})()` syntax).
  - Lower concrete typed variadic functions (`...int64`, `...string`, etc.) to `Vec<T>` without `M_GO_VARIADIC` and pack call sites (`0` args -> `Vec.<T>.new()`, `N` args -> push block, single `xs...` -> `xs`); keep `M_GO_VARIADIC` honestly for `...interface{}`/`...any` and mixed spread calls.
  - Emit `Map.new()` + `.insert(...)` for `map[K]V{ ... }` composite literals instead of struct-literal syntax.
  - Emit `for i in 0{ty}..{hi}` for Go 1.22 range-over-int loops instead of `0usize..N.len()`.

### TypeScript (`crates/slime-port/src/ts/`)
- **`lex.rs`:**
  - Skip leading `#!` shebang on line 1.
  - Support ES `#private` field identifiers (`#` followed by ASCII alpha/`_`/`$`).
  - Add `"else"` to `prev_allows_regex`.
  - Decode `\xXX`, `\uXXXX`, and `\u{...}` escapes in strings and template text chunks via `push_js_escape`.
  - Parse quoted strings, nested backticks, and `//`/`/* */` comments inside template `${...}` expressions via `skip_template_expr`.
- **`ast.rs` + `parse.rs`:**
  - Support `export type { ... } [from "..."]`, anonymous `export default function` / `export default class`, multiline `import`, `with`/`assert` import attributes, and ambient `declare module`/`namespace`/`global` blocks.
  - Handle interface index signatures `[k: string]: T` and balanced method-signature skipping.
  - Handle class `abstract`/`get`/`set` modifiers, optional/definite-assignment fields (`?`/`!`), and `#private` fields.
  - Support array destructuring (`Stmt::ArrayBinding`, flagged `M_TS_DYNAMIC`), object destructuring with rename/rest (`{ a: alias, b = 1, ...rest }`), and comma-separated multi-declarator statements (`Stmt::Decls`, preserving every binding!).
  - Support `for await (...)` and destructured `for (const [k, v] of ...)`.
  - Support `async` and generic `<T,>` arrow functions, arrow return types containing braces, `function` / `async function` expressions (`Expr::Arrow` with `is_async: bool`), `delete` unary operator (flagged `M_TS_DYNAMIC`), optional calls `fn?.()` / optional index `arr?.[i]`, and computed/numeric/`async` object literal entries.
- **`emit.rs`:**
  - **Merge `sub.em.diagnostics`, `sub.em.obligations`, `sub.em.uses_trusted`, and `sub.em.capabilities` back into `self.em` when emitting `Expr::Arrow`** (fixes silent diagnostic drop bug inside arrows!), bind arrow parameter types, and emit `M_TS_ASYNC` when `is_async` is true.
  - Parse and render `TemplatePart::Expr` via `parse::template_expression` (flagging `M_TS_DYNAMIC` if unparseable) and return owned `String` (with `String.from(...)`) from TS `string`-returning functions whose body returns a template literal (avoids Slime `E_BORROW_ESCAPE`).
  - Recurse through `Stmt::Decls`, `Stmt::Var`, `Stmt::Return`, and nested expressions in `collect_ts_mut_locals`, emit `mut` on mutated collection parameters (`Vec`/`Map`) and shadow-`mut` on mutated scalar parameters, and track `fn_mut_params` so call sites automatically emit `mut` (fixes `E0405`/`E0406`).

## Before vs After — TDD Parity & Regression Suite

Exact baseline on `63495054` (before any `src/{c,go,ts}/` edits):
```text
running 6 tests
test go_closures_variadics_maps_range_int_and_embeds_match_go ... FAILED
test ts_runtime_parity_template_escape_multi_var_and_pop_mut_match_node ... FAILED
test ts_real_world_syntax_parses_and_preserves_inner_diagnostics ... FAILED
test c_typedef_ptr_sizeof_exprs_borrows_printf_and_puts_match_clang ... FAILED
test go_closure_and_variadic_negative_controls_never_drop_diagnostics ... FAILED
test c_negative_controls_stay_honestly_flagged ... FAILED

test result: FAILED. 0 passed; 6 failed; 0 ignored; 0 measured; 0 filtered out
```
Specific base failures proven before fixing:
- `c_adv.c`: parse error at line 33 on C99 compound literal `(struct Outer){ ... }`.
- `c_neg.c`: missed `M_C_ALIAS` on `alias(&p->a, &p->a)`.
- `main.go`: parse error at line 11 on embedded pointer struct field `*Base`.
- `go_neg.go`: silent diagnostic drop — `unsafe.Pointer(nil)` inside closure emitted zero `M_GO_UNSAFE`.
- `modern.ts`: lex error at line 1 on `#!` shebang.
- `parity.ts`: parse error at line 7 on `let a: number = 2, b: number = 3;`.

After fixes (with live `clang -std=c11 -O2`, `go run`, and `node` oracles, and strict byte-for-byte stdout equality across Slime **VM, JIT, native, and Wasm**):
```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="/Users/rcourson/Documents/Vibe/slime/.slime-local/targets/helium-z02-cgo"
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
cargo test --locked --offline -p slime-port \
  --test z02_helium_cgo_ts_parity \
  --test z02_c_go_ts_parity \
  --test z02_c_programs \
  --test z02_c_sizeof_and_blood \
  --test z02_go_parallel \
  --test z02_failing_controls \
  --test z02_review_birch_adversarial \
  --test z02_review_spruce_w1j_adversarial \
  --test z02_function_caps \
  --no-fail-fast
cargo test --locked --offline -p slime-port --test z02_linked_packages -- --skip blood_
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
```

| Test Target | Before (`63495054`) | After (`HEAD`) | Notes |
| --- | ---: | ---: | --- |
| `z02_helium_cgo_ts_parity` | `0 / 6` | **`6 / 6`** | Live `clang`/`go run`/`node` vs Slime **VM, JIT, native, Wasm** (byte-for-byte stdout match) + negative controls |
| `z02_c_go_ts_parity` | — | **`3 / 3`** | Live `clang`, `go test`, `node --test` vs `slime test` |
| `z02_c_programs` | — | **`3 / 3`** | Multi-binary C programs, `argv`, unsafe format & salt controls |
| `z02_c_sizeof_and_blood` | — | **`2 / 2`** | Live `clang` LP64 `sizeof` oracle + Blood v0.0.27 parser |
| `z02_go_parallel` | — | **`2 / 2`** | Live `go test` + parallel assign & named returns |
| `z02_failing_controls` | — | **`6 / 6`** | Malformed syntax, union tainting, slice/alias controls |
| `z02_function_caps` | — | **`2 / 2`** | Runtime limit & worker call controls |
| `z02_review_birch_adversarial` | — | **`6 / 6`** | Adversarial precedence, ASI, regex-vs-div, malformed inputs |
| `z02_review_spruce_w1j_adversarial` | — | **`4 / 4`** | Adversarial `sizeof` & Blood v0.0.27 |
| `z02_linked_packages -- --skip blood_` | — | **`22 / 22`** | All C, Go, and TS linked multi-file package tests |
| `z02_review_helium_cgo_ts` | `3 / 8` (`c320e081`) | **`8 / 8`** | Independent blind review suite by `@rev-tuple` (all 5 findings fixed, zero edits to test file) |
| `z02_w4c_multilang_parity` | — | `3 / 4` | All 3 C/Go/TS tests **PASS**; `blood_if_let_while_let_closure_and_guard_emit_clean_slime` is **pre-existing** on `63495054` (untouched `blood/` emits `loop` instead of `while true`) |
| `cargo clippy --all-targets -- -D warnings` | — | **0 warnings, 0 errors** | Clean strict Clippy on `slime-port` |

## Review Round Fixes (`c320e081` → `HEAD`, `#104`)

1. **C `crates/slime-port/src/c/emit/process.rs`:** Emit Slime format specs as `[[>] [+] [0] [width]]` (so `%+5d` emits `>+5` instead of `>5+`, matching `FormatSpec::parse`).
2. **Go `crates/slime-port/src/go/emit.rs`:** Replace flattened `collect_declared_locals` + `collect_mut_targets` with lexical-scope `writes_outer_capture` so inner-block shadowing (`if true { x := 3; ... }`) no longer masks outer `x = 2` mutations (`M_GO_CLOSURE`); also avoid spurious `;` immediately after `{` or before `}` when flattening closure statements.
3. **Go `crates/slime-port/src/go/emit.rs`:** Recurse `binding_type` over unary `-`/`+`/`^` so `n := -3` infers `i64` and `for i := range n` lowers to `for i in 0i64..n` (0 iterations for negative `n`).
4. **TS `crates/slime-port/src/ts/emit.rs`:** Check `ts_type_is_dynamic(ret_ty.as_deref())` on `Expr::Arrow` so `(x: number): any => x` emits `M_TS_ANY`.
5. **TS `crates/slime-port/src/ts/emit.rs`:** Compute `fn_mut_params` to a fixed point and mark call arguments passed to `mut` params inside `collect_ts_mut_expr` so transitive collection mutation (`caller` passing `arr` to `pushOne(arr)`) marks `let mut arr` cleanly.

## Honest Open Gaps (No Nerfs)

1. **External open-20 C/Go/TS repositories are not cached offline on this host:** per `AGENTS.md`, no unapproved downloads were performed, so `open20_{c,go,ts}_summary.json` were **not** regenerated; the 85% open-package target remains open until measured against the cached 60 external repos.
2. **Remaining genuinely manual/platform constructs kept honestly diagnosed:**
   - C: `M_C_ALLOC` (`malloc`/`calloc`/`realloc`/`free`/`memcpy`/`memmove`/`memset`), `M_C_GOTO`/`M_C_LABEL`, `M_C_UNION`, `M_C_INLINE_ASM`, `M_C_VARIADIC`, `M_C_RAW_PTR` (escaping/void*/double pointers), `M_C_ARROW` (non-record/indexed pointers), `M_C_PRINTF` (`%p`, `%n`, `%o`, dynamic formats, expression-position `printf`).
   - Go: `M_GO_TYPE_ASSERT`, `M_GO_TYPE_SWITCH`, `M_GO_INTERFACE`, `M_GO_DEREF`, `M_GO_CHAN`, `M_GO_GOROUTINE`, `M_GO_SELECT`, `M_GO_UNSAFE`, `M_GO_GOTO`, `M_GO_FALLTHROUGH`, `M_GO_VARIADIC` (for `interface{}`/`any` or mixed spreads), `M_GO_CLOSURE` (for mutating captures, multi-return/error closures, or closures with inner diagnostics).
   - TypeScript: `M_TS_ANY`, `M_TS_DYNAMIC` (destructuring, `typeof`, `delete`, unparseable template exprs), `M_TS_ASYNC`, `M_TS_TRY_CATCH`, `M_TS_THROW`, `M_TS_REGEX`, `M_TS_FOR_IN`, `M_TS_OPTIONAL_CHAIN`.
3. **Pre-existing Blood test failure (untouched):** `z02_w4c_multilang_parity::blood_if_let_while_let_closure_and_guard_emit_clean_slime` (and the corresponding assertion in `z02_review_birch_w4c_adversarial`) expects `"while true"` while untouched `src/blood/` emits `"loop"`. Owned separately by `build-z02-blood`.
4. **Cross-OS runs:** Linux x86-64 / Windows / Linux ARM64 runs not executed for this branch.
