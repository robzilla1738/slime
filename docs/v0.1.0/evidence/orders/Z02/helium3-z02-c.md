# Z02 Helium-3 — C11 Frontend & `open20_c` Migration (Round 2)

- **Branch:** `v0.1.0/fix/helium3-z02-c`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Blind review incorporated:** `origin/v0.1.0/review/helium3-z02-c` (`4b1d5d7776d39692f1cd0c2a1eebe1fb1b033811`) — `crates/slime-port/tests/z02_rev3_gamma_blind_c_open20.rs` checked out verbatim (zero assertions edited).
- **Ownership:** `crates/slime-port/src/c/`, `crates/slime-port/tests/z02_helium3_c_open20.rs`, `crates/slime-port/tests/z02_rev3_gamma_blind_c_open20.rs` (verbatim from reviewer), `docs/v0.1.0/evidence/orders/Z02/open20_c_summary.json`, and this file.
- **Host / Toolchain:**
  - `Darwin 27.3.0 arm64`
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `Homebrew clang version 23.1.8`
  - `Python 3.15.3`
  - Release Slime compiler provided via `SLIME_BIN` (built from `1ced669432d7dfb9302d383e0f5e05231e0e9a03`).

## Summary

| Measurement | Files | Parse Errors | Clean / Total Prod Fns | Clean % | Clean / Total Test Fns |
| --- | ---: | ---: | ---: | ---: | ---: |
| Prior committed `open20_c_summary.json` (pre-`includes.rs`) | 147 | 31 | 186 / 725 | 25.66% | 205 / 282 |
| Exact `1ced6694` base (`base_summary.json`) | 147 | 114 | 134 / 402 | 33.33% | 7 / 8 |
| Round 1 (`843fb1e2`, prior to removing unsound embedded-union shortcut) | 147 | 45 | 480 / 1,141 | 42.07% | 622 / 867 |
| **Round 2 final (`open20_c_summary.json`)** | **147** | **45** | **337 / 1,141** | **29.54%** | **622 / 867** |

> **Honest status against the `85.00%` target:** The `85.00%` unedited-function target is **NOT met** (`29.54%`, `337 / 1,141`). Round 2 strictly prioritized soundness over headline percentage: after independent blind review caught that lowering embedded unions as non-overlapping product structs silently miscompiles overlapping fields and type-puns, `tagged_union_types` was removed completely so every C `union` (standalone or embedded) remains honestly flagged `M_C_UNION` (`3 -> 284` dirty prod fns; `cmp` `177 -> 100`, `pdjson` `50 -> 7`, `parson` `36 -> 15`, `tiny_regex_c` `14 -> 12`). Zero diagnostics are weakened, suppressed, or bypassed.

### Highlights

- **0 syntax parse errors** across all 102 `.c` files whose headers exist in the 20 pinned repositories (`114 -> 45` parse errors vs `1ced6694`; `17 / 20` repos parse with `pe=0`, up from `7 / 20`).
- **All 45 remaining parse errors** come strictly from missing build-generated or external headers absent from the pinned git trees:
  - `llhttp` (6): `llhttp.h` (TypeScript-generated at build time) and `fixture.h`.
  - `miniz` (20): `miniz_export.h` (CMake-generated).
  - `cJSON` (19): Unity example/mock headers (`Types.h`, `CException.h`, `funky.h`, `cmock.h`).
- **+203 clean prod functions (`2.51x`)** vs `1ced6694` (`134 -> 337`), with `cJSON.c` deduplicated across 20 test includes (`skip_fn_counts`) and zero silent miscompilations across all **24/24** blind adversarial tests.
- **Live `clang -std=c11 -O2` runtime parity across VM, JIT, and Native** verified on:
  - Real unmodified `tiny-AES-c` (`aes.c`): **AES-128 ECB (NIST SP 800-38A F.1.1), CBC decrypt (`buf += 16` cursor lowering), and CTR** (excluding `AES_CBC_encrypt_buffer`, honestly flagged for `Iv = buf` aliasing).
  - Real unmodified `pcg-c-basic` (`pcg_basic.c`): `pcg32_srandom_r` + `pcg32_random_r`.
  - All 24 blind adversarial tests in `z02_rev3_gamma_blind_c_open20.rs` and all synthetic tests in `z02_helium3_c_open20.rs`.

## Per-Package Before / After (`open20_c`)

| Package | Files | Prior Snapshot | `1ced6694` Base | Round 2 Final (`open20_c_summary.json`) | Tests Clean |
| --- | ---: | --- | --- | --- | ---: |
| `cjson` | 73 | 42/101 (41.58%, pe=5) | 6/7 (85.71%, pe=65) | 92/304 (30.26%, pe=19) | 598/802 |
| `cmp` | 8 | 49/280 (17.50%, pe=2) | 92/274 (33.58%, pe=3) | 100/309 (32.36%, pe=0) | 2/2 |
| `dmt` | 2 | 1/10 (10.00%, pe=0) | 1/9 (11.11%, pe=1) | 1/10 (10.00%, pe=0) | 0/0 |
| `hashmap_c` | 1 | 0/0 (0.00%, pe=1) | 12/38 (31.58%, pe=0) | 12/38 (31.58%, pe=0) | 0/0 |
| `ini` | 1 | 0/10 (0.00%, pe=0) | 0/10 (0.00%, pe=0) | 1/10 (10.00%, pe=0) | 0/0 |
| `jsmn` | 3 | 0/5 (0.00%, pe=0) | 5/15 (33.33%, pe=0) | 8/27 (29.63%, pe=0) | 13/17 |
| `llhttp` | 6 | 55/133 (41.35%, pe=1) | 0/0 (0.00%, pe=6) | 0/0 (0.00%, pe=6) | 0/0 |
| `log_c` | 1 | 6/12 (50.00%, pe=0) | 6/12 (50.00%, pe=0) | 6/12 (50.00%, pe=0) | 0/0 |
| `map` | 1 | 1/12 (8.33%, pe=0) | 2/12 (16.67%, pe=0) | 2/12 (16.67%, pe=0) | 0/0 |
| `microtar` | 1 | 2/25 (8.00%, pe=0) | 0/0 (0.00%, pe=0) | 11/25 (44.00%, pe=0) | 0/0 |
| `miniz` | 22 | 2/15 (13.33%, pe=12) | 0/1 (0.00%, pe=20) | 0/1 (0.00%, pe=20) | 0/1 |
| `mjson` | 2 | 0/0 (0.00%, pe=2) | 0/0 (0.00%, pe=2) | 20/57 (35.09%, pe=0) | 4/14 |
| `parson` | 2 | 0/0 (0.00%, pe=2) | 0/0 (0.00%, pe=2) | 15/156 (9.62%, pe=0) | 2/18 |
| `pcg_c_basic` | 4 | 1/6 (16.67%, pe=3) | 9/12 (75.00%, pe=0) | 9/12 (75.00%, pe=0) | 0/0 |
| `pdjson` | 4 | 10/57 (17.54%, pe=2) | 0/0 (0.00%, pe=4) | 7/62 (11.29%, pe=0) | 0/2 |
| `sds` | 1 | 0/0 (0.00%, pe=1) | 0/0 (0.00%, pe=1) | 20/49 (40.82%, pe=0) | 0/0 |
| `siphash` | 4 | 1/4 (25.00%, pe=0) | 1/4 (25.00%, pe=0) | 1/4 (25.00%, pe=0) | 0/0 |
| `tiny_aes_c` | 2 | 6/24 (25.00%, pe=0) | 0/0 (0.00%, pe=2) | 20/23 (86.96%, pe=0) | 2/7 |
| `tiny_regex_c` | 7 | 10/22 (45.45%, pe=0) | 0/0 (0.00%, pe=7) | 12/21 (57.14%, pe=0) | 1/3 |
| `vec` | 2 | 0/9 (0.00%, pe=0) | 0/8 (0.00%, pe=1) | 0/9 (0.00%, pe=0) | 0/1 |
| **Total** | **147** | **186/725 (25.66%, pe=31)** | **134/402 (33.33%, pe=114)** | **337/1,141 (29.54%, pe=45)** | **622/867** |

Note on `cjson`: `tests/*.c` files include `../cJSON.c` via `common.h`. `skip_fn_counts` in `crates/slime-port/src/c/mod.rs` ensures functions originating from included `.c` files are counted once instead of 20x.

## Round 2 Fixes (All 13 Blind-Review Findings Resolved)

1. **Truthiness NULL checks (`state.rs`):** Added `Uses::cond_expr` for `if`/`while`/`do`/`for`, `?:`, `!`, `&&`, `||`, marking boolean-tested pointer identifiers in `non_scalar_ptrs` so `if (out) { *out = v; }` is never misclassified as a scalar borrow.
2. **Nullable slice deref (`emit.rs`):** `*p` on non-scalar `[T]` slices now always emits `M_C_RAW_PTR` instead of silently lowering to `p[0usize]`.
3. **Embedded union soundness (`emit.rs`):** Removed the unsound `tagged_union_types` shortcut and dead `scan_standalone_unions_*` helpers. Every C `union` (standalone or embedded) stays in `union_types` with `M_C_UNION` and `M_C_SIZEOF`. Moved `struct TaggedUnion` in `z02_helium3_c_open20.rs` into `negative_controls_remain_honestly_flagged`.
4. **Slice-cursor offset on `memcmp` & undeclared calls (`emit/process.rs`, `emit.rs`):** `render_bytes_slice` now applies `slice_cursor_params` offsets (fixing `memcmp(buf, ...)` after `buf += 2`), and `render_call_inner` flags `M_C_RAW_PTR` when a cursor-stepped slice is passed to an undeclared function.
5. **`#undef` on predefined macros (`includes.rs`):** `undef` now removes from both `self.macros` and `self.predefined`.
6. **`#if` ternary usual arithmetic conversions (`includes.rs`):** `parse_ternary` now returns `t.1 || f.1` signedness regardless of which branch is taken.
7. **Strict `#if`/`#elif` validation (`includes.rs`):** Removed `.unwrap_or(false)` fallback on `#if`/`#elif` (evaluating `#elif` only when `*outer && !*taken`), and required `!toks.is_empty() && p.pos == toks.len()` in `eval_if` so `#if 1 trailing_junk` and `#if 08` fail loudly with `parse_errors > 0`.
8. **Block-wrapped error-only `goto` (`emit.rs`):** Replaced `matches!(prefix.last(), Some(Stmt::Return(..)))` with recursive `always_exits` so `{ return x + 1; }` and exhaustive `if`/`else` returns stay flagged `M_C_GOTO`.
9. **Duplicate `#define` emission on `#undef`/redefine (`includes.rs`):** Tracked emitted `#define` line indices in `output_lines`/`define_lines` and blanked superseded lines in place (preserving line numbers for `headers` and diagnostics) to prevent duplicate `pub const` (`E0210`).
10. **`memcpy`/`memmove`/`memset` `mut` destination (`emit.rs`):** Extended `collect_written_expr` to mark arg 0 root identifier as written so `dst` gets `mut` (fixing `E0405`).
11. **`(a ** p)` multiplication vs cast (`parse.rs`):** Tightened `looks_like_cast` so `saw_ptr_cast` stays true only when tokens after the type ident are exclusively `*` and `const`/`volatile`/`restrict` qualifiers.
12. **C11 separate `struct` tag vs `typedef` namespace (`emit.rs`, `emit/storage.rs`):** `layout_of_ctype` now checks `struct_ctypes` when `ty.is_struct || ty.is_union`, and checks `typedef_ctypes` first (falling back to `struct_ctypes` only if no non-self typedef exists) otherwise. Colliding struct tags emit as `c_struct_<tag>` via `shadowed_struct_tags` to avoid `E0210`, matching `clang` (`sizeof(Bar)=4`, `sizeof(struct Bar)=16`).
13. **Mutable fixed-array slice forwarding (`emit.rs`):** When `param_is_slice && is_fixed_array && mp_set.contains(&i)`, `render_call_inner` now emits `data[0usize..data.len()]` instead of `data.as_slice()`, avoiding Slime's `mut mut [u32]` quirk on `shared-1ced6694`-era compilers.
14. **Read-only local struct borrow mutation guard (`emit.rs`):** Added `cur_mut_written` check to `ro_record` so `const struct Pair *p = &s; s.x = 99;` never copies a stale snapshot of `s`.

## Round 1 Foundations Preserved

- Full C11 preprocessor (`includes.rs`), self-typedef/empty-struct forward upgrades (`headers.rs`), `Expr::ArrayDesignated`, `typedef ret *(*name)(args);`, preserved typedef `array_dims`, fn-ptr struct fields, deterministic nested anonymous struct/union names, header-defined typedef pointer cast recognition, local `enum { ... } var = init;`, `va_arg` type arg, `parse_param_list` `(void *p)` backtracking fix, `cJSON.c` `.c`-include deduplication (`skip_fn_counts`).
- `scalar_borrows`, `byte_void_params`, `const unsigned char *` -> `[u8]`, `fn_mut_params` propagation, `Arr2dPack` 2D array-typedef pointers, `raw_fn_sig` on `Expr::Member` callees, `memset(&local, 0, sizeof(local))`, typed byte-slice `memcpy`/`memmove`, `fprintf(stdout, ...)`, trailing cleanup `goto` with hoisted `VarDecl`s, `slice_cursor_params`, `(8, 8)` LP64 `fn_sig` layout, `@copy` omitted on structs with `fn_sig` fields, and `infer_expr_type`/`render_cond`/`Expr::Float`/`(int)(bool)` fixes.

## Diagnostic Breakdown (`dirty_prod_by_diag`)

| Diagnostic | `1ced6694` Base | Round 1 | Round 2 Final |
| --- | ---: | ---: | ---: |
| `M_C_RAW_PTR` | 214 | 565 | 531 |
| `M_C_UNION` | 84 | 3 | 284 |
| `M_C_ARROW` | 73 | 113 | 227 |
| `M_C_ADDR_OF` | 105 | 147 | 213 |
| `M_C_ALLOC` | 38 | 134 | 134 |
| `M_C_INC_DEC_EXPR` | 8 | 33 | 35 |
| `M_C_GOTO` | 9 | 24 | 24 |
| `M_C_LABEL` | 9 | 24 | 24 |
| `M_C_PRINTF` | 10 | 24 | 24 |
| `M_C_SIZEOF` | 7 | 20 | 44 |
| `M_C_FALLTHROUGH` | 10 | 18 | 18 |
| `M_C_VARIADIC` | 2 | 12 | 12 |
| `M_C_ARRAY` | 2 | 5 | 5 |
| `M_C_MUT_GLOBAL` | 0 | 4 | 4 |
| `M_C_INIT` | 1 | 3 | 3 |

Raw counts rose vs `1ced6694` because 739 more production functions (`402 -> 1,141`) now parse instead of failing at preprocessing/parsing (`114 -> 45` parse errors), and Round 2 honestly flags all embedded unions (`M_C_UNION: 3 -> 284`).

## Open Gaps (Why `29.54% < 85.00%`)

1. **Unions & structs containing unions (`284` dirty fns):** `parson` (`122`), `cmp` (`101`), `pdjson` (`50`), `tiny_regex_c` (`8`), `cjson` (`3`). Safely lowering embedded unions requires either true disjoint-tag proof + tagged Slime `enum` conversion or byte-overlay storage (for pointer-free scalar/array unions only; `json_source`, `JSON_Value_Value`, and `regex_t` hold pointers).
2. **Heap/ownership & nullable DOM pointers (`134` `M_C_ALLOC`, `531` `M_C_RAW_PTR`, `227` `M_C_ARROW`):** `cjson`, `parson`, `sds` (negative header offset `s - hdrlen`), `hashmap_c`, `map`, `vec`, `dmt`, `pdjson` use `malloc`/`calloc`/`realloc`/`free`, nullable `T *`/`T **` trees, and generic `void *` callbacks.
3. **Variadics (`12`), error-only/nested `goto` (`24`), opaque address casts (`3`, `pcg-c-basic` demos), unsupported `printf` formats (`24`, e.g. `%.2x`/`%.*s`/`fprintf(stderr, ...)`), `switch` fallthrough (`18`), and complex `++`/`--` (`35`).**
4. **Missing generated/external headers (`45` parse errors):** `llhttp.h`/`fixture.h`, `miniz_export.h`, and `cJSON` Unity mock headers are not checked into the pinned repos.

## Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=.slime-local/targets/helium3-z02-c
export SLIME_BIN=/path/to/slime-1ced6694

cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo test --locked --offline -p slime-port \
  --test z02_rev3_gamma_blind_c_open20 \
  --test z02_helium3_c_open20
cargo build --locked --offline -p slime-port --bin slime-port
"$CARGO_TARGET_DIR/debug/slime-port" batch c .slime-local/cache/open20/c_dirs.txt \
  -o "$CARGO_TARGET_DIR/open20_out_r2" --json > "$CARGO_TARGET_DIR/r2_summary.json"
cargo test --locked --offline -p slime-port \
  --test z02_corpus20_parity \
  --test z02_c_programs \
  --test z02_c_sizeof_and_blood \
  --test z02_c_go_ts_parity \
  --test z02_helium_cgo_ts_parity \
  --test z02_helium2_cgo_ts_parity \
  --test z02_review_delta_cgo_ts_adversarial \
  --test z02_failing_controls
cargo test --locked --offline -p slime-port --test z02_linked_packages -- --skip blood_
```

| Check | Result |
| --- | --- |
| `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings` | PASS (0 warnings, 0 errors) |
| `z02_rev3_gamma_blind_c_open20` (verbatim from `4b1d5d77`) | PASS (24/24) |
| `z02_helium3_c_open20` | PASS (4/4; live VM/JIT/Native vs `clang -std=c11 -O2`, incl. real `tiny-AES-c` ECB+CBC-dec+CTR & `pcg-c-basic`) |
| `z02_corpus20_parity` | PASS (3/3) |
| `z02_c_programs` | PASS (3/3) |
| `z02_c_sizeof_and_blood` | PASS (2/2) |
| `z02_c_go_ts_parity` | PASS (3/3) |
| `z02_helium_cgo_ts_parity` | PASS (6/6) |
| `z02_helium2_cgo_ts_parity` | PASS (5/5) |
| `z02_review_delta_cgo_ts_adversarial` | PASS (12/12) |
| `z02_failing_controls` | PASS (6/6) |
| `z02_linked_packages -- --skip blood_` | PASS (22/22) |
| **Total tests run** | **90 / 90 PASS** |
