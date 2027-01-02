# Z02 Helium-3 — C11 Frontend & `open20_c` Migration

- **Branch:** `v0.1.0/fix/helium3-z02-c`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Ownership:** `crates/slime-port/src/c/`, `crates/slime-port/tests/z02_helium3_c_open20.rs`, `docs/v0.1.0/evidence/orders/Z02/open20_c_summary.json`, and this file.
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
| **This branch (`open20_c_summary.json`)** | **147** | **45** | **480 / 1,141** | **42.07%** | **622 / 867** |

> **Honest status against the `85.00%` target:** The `85.00%` unedited-function target is **NOT met** (`42.07%`, `480 / 1,141`). No diagnostic was weakened, suppressed, or bypassed to inflate the count. On the contrary, fixing a parameter-parsing bug (`(void *p)` previously consumed `void` and misparsed as `int *p`) and flagging unlowered pointer-cursor `+=`/`-=` statements lowered the count slightly in favor of strict soundness. Every remaining failure belongs to real C constructs that Slime does not yet lower soundly without unsafe/raw-pointer emulation or missing build-generated headers (detailed under **Open Gaps** below).

### Highlights

- **0 syntax parse errors** across all 102 `.c` files whose headers are checked into the 20 pinned repositories (`114 -> 45` parse errors vs `1ced6694`; `17 / 20` repos parse with `pe=0`, up from `7 / 20` on `1ced6694`).
- **All 45 remaining parse errors** come strictly from missing build-generated or external headers absent from the pinned git trees:
  - `llhttp` (6): `llhttp.h` (TypeScript-generated at build time) and `fixture.h`.
  - `miniz` (20): `miniz_export.h` (CMake-generated).
  - `cJSON` (19): Unity example/mock headers (`Types.h`, `CException.h`, `funky.h`, `cmock.h`).
- **+346 clean prod functions (`3.58x`)** vs `1ced6694` (`134 -> 480`), and **+294 (`2.58x`)** vs the prior committed snapshot (`186 -> 480`), even after deduplicating `cJSON.c` included across 20 test files (`skip_fn_counts`).
- **Live `clang -std=c11 -O2` runtime parity across VM, JIT, and Native** verified on:
  - Real unmodified `tiny-AES-c` (`aes.c`): **AES-128 ECB (NIST SP 800-38A F.1.1), CBC decrypt (with `buf += 16` cursor lowering), and CTR** (excluding `AES_CBC_encrypt_buffer`, which remains honestly flagged for `Iv = buf` aliasing).
  - Real unmodified `pcg-c-basic` (`pcg_basic.c`): `pcg32_srandom_r` + `pcg32_random_r`.
  - Synthetic C11 preprocessor, header, macro, designated initializer, tagged union, scalar out-param, 2D array-typedef pointer, byte-cast-only `void *`, `memset`/`memcpy`/`memmove`, structured cleanup `goto`, `sizeof` with fn-ptr fields, `fprintf(stdout, ...)`, prefix `++`/`--`, and `arr[i++]` suites.

## Per-Package Before / After (`open20_c`)

| Package | Files | Prior Snapshot | `1ced6694` Base | Final (`open20_c_summary.json`) | Tests Clean |
| --- | ---: | --- | --- | --- | ---: |
| `cjson` | 73 | 42/101 (41.58%, pe=5) | 6/7 (85.71%, pe=65) | 92/304 (30.26%, pe=19) | 598/802 |
| `cmp` | 8 | 49/280 (17.50%, pe=2) | 92/274 (33.58%, pe=3) | 177/309 (57.28%, pe=0) | 2/2 |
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
| `parson` | 2 | 0/0 (0.00%, pe=2) | 0/0 (0.00%, pe=2) | 36/156 (23.08%, pe=0) | 2/18 |
| `pcg_c_basic` | 4 | 1/6 (16.67%, pe=3) | 9/12 (75.00%, pe=0) | 9/12 (75.00%, pe=0) | 0/0 |
| `pdjson` | 4 | 10/57 (17.54%, pe=2) | 0/0 (0.00%, pe=4) | 50/62 (80.65%, pe=0) | 0/2 |
| `sds` | 1 | 0/0 (0.00%, pe=1) | 0/0 (0.00%, pe=1) | 20/49 (40.82%, pe=0) | 0/0 |
| `siphash` | 4 | 1/4 (25.00%, pe=0) | 1/4 (25.00%, pe=0) | 1/4 (25.00%, pe=0) | 0/0 |
| `tiny_aes_c` | 2 | 6/24 (25.00%, pe=0) | 0/0 (0.00%, pe=2) | 20/23 (86.96%, pe=0) | 2/7 |
| `tiny_regex_c` | 7 | 10/22 (45.45%, pe=0) | 0/0 (0.00%, pe=7) | 14/21 (66.67%, pe=0) | 1/3 |
| `vec` | 2 | 0/9 (0.00%, pe=0) | 0/8 (0.00%, pe=1) | 0/9 (0.00%, pe=0) | 0/1 |
| **Total** | **147** | **186/725 (25.66%, pe=31)** | **134/402 (33.33%, pe=114)** | **480/1,141 (42.07%, pe=45)** | **622/867** |

Note on `cjson`: `tests/*.c` files include `../cJSON.c` via `common.h`. `skip_fn_counts` in `crates/slime-port/src/c/mod.rs` ensures functions originating from included `.c` files are counted once instead of 20x.

## Changes Made (`crates/slime-port/src/c/`)

- `includes.rs`: Full C11 preprocessor with LP64 predefined macros for `#if`/`#elif`, `i128`+unsigned `#if` expression evaluator (`defined`, ternary, full precedence, hex/oct/bin/char literals), `#undef`, active-only `#error`, package-local `#include` search strictly under repo root with std-header fallback skipping, object-like and function-like macro expansion (`#`, `##`, `__VA_ARGS__`, blue-painting recursion guard), `<inttypes.h>` `PRI*` and repo-relative `__FILE__`.
- `headers.rs`: Allow self-typedef forward declarations (`typedef struct Foo Foo;`) and empty struct forward declarations to upgrade to full definitions.
- `ast.rs` & `parse.rs`: Added `Expr::ArrayDesignated`; `typedef ret *(*name)(args);`; preserved `array_dims` on typedefs; fn-ptr struct fields; deterministic nested anonymous struct/union names (`parent` + `fname`); header-defined typedef pointer cast recognition; local `enum { ... } var = init;`; `va_arg(ap, Type)` second-arg type parsing; fixed `parse_param_list` bug where `(void *p)` consumed `void` without backtracking and misparsed every first `void *` param as `int *p`.
- `mod.rs`: Deduplicated function counts for `#include`d `.c` files (`skip_fn_counts`).
- `state.rs`: Added `scalar_borrows`, `byte_void_params`, `indexed_strict`, forwarded-param propagation (restricted to `void`/`char`/scalar pointers so struct pointers never downgrade to slices), `void_byte_casts`/`void_raw_uses`, `array_typedefs`, and `Console` effect for `fprintf`.
- `emit/storage.rs`: Extended `field_borrow` (`&arr[i]`, `&p->field`, nested `Member`/`Index`), added `scalar_borrow_arg` and `render_place_base`.
- `emit/process.rs`: Added `-` left-align flag (`<{w}`) and `h`/`hh` length modifiers to `parse_printf_spec`.
- `emit.rs`:
  - Classified unions strictly: embedded unions inside tagged structs (with scalar/enum/fn_ptr tag and zero standalone uses) emit as product structs with LP64 union size; standalone or untagged unions keep `M_C_UNION` and `M_C_SIZEOF` (e.g. `unity.c:1221`).
  - Self-typedef shadow guard and `struct_ctypes`-before-`typedef_ctypes` lookup in `layout_of_ctype`; `(8, 8)` LP64 layout for `fn_sig` fields; omitted `@copy` on structs containing `fn_sig` fields; deduplicated `imports` in `emit_linked`.
  - Fixed `const unsigned char *` -> `[u8]` (not `str`); transitive `fn_mut_params` propagation and `mut ` call-site insertion; `.as_slice()` only for non-array-typedef slice params; `try_render_array_ptr_cast_call` packing/unpacking `state_t *` (`[[u8; M]; N]`).
  - Lowered `scalar_borrows`, `byte_void_params`, 1-element struct arrays `T s[1]`, `raw_fn_sig` on `Expr::Member` callees, read-only local struct borrows and byte-slice aliases, `char s[] = "..."`, C99 array designators, `ptr + off` indexing, prefix `++`/`--`, postfix `++`/`--` on `(*scalar_ptr)`/`arr[i]`/`s.field`, `memset(&local, 0, sizeof(local))`, typed byte-slice `memcpy`/`memmove` (via `Vec.new()` push loop for overlap safety), `fprintf(stdout, ...)`, and non-nested trailing forward cleanup `goto cleanup;` (hoisting prefix `VarDecl`s; keeping `M_C_GOTO` on error-only or nested-loop gotos).
  - Added `slice_cursor_params` lowering for non-aliasing slice parameters updated only by `p += n` / `p -= n` (emitting `let mut _c_off_<p>: usize = 0usize` and offsetting reads/subslices/`memcpy`/`memmove`/`Arr2dPack`), while explicitly flagging `M_C_RAW_PTR` on unlowered `slice += n` and on cursor-stepped slices cast or passed to non-slice params.
  - Fixed `infer_expr_type` (`global_ctypes`, `Expr::Member`, `Expr::Unary("*")`, `u8`/`i8`/`u16`/`i16` promotion on both sides), `render_cond` integer literals, `Expr::Float` (`0.`/`.5`), and `(int)(bool)` casts.

## Diagnostic Breakdown (`dirty_prod_by_diag`)

| Diagnostic | `1ced6694` Base | Final |
| --- | ---: | ---: |
| `M_C_RAW_PTR` | 214 | 565 |
| `M_C_ADDR_OF` | 105 | 147 |
| `M_C_ALLOC` | 38 | 134 |
| `M_C_ARROW` | 73 | 113 |
| `M_C_INC_DEC_EXPR` | 8 | 33 |
| `M_C_GOTO` | 9 | 24 |
| `M_C_LABEL` | 9 | 24 |
| `M_C_PRINTF` | 10 | 24 |
| `M_C_SIZEOF` | 7 | 20 |
| `M_C_FALLTHROUGH` | 10 | 18 |
| `M_C_VARIADIC` | 2 | 12 |
| `M_C_ARRAY` | 2 | 5 |
| `M_C_MUT_GLOBAL` | 0 | 4 |
| `M_C_INIT` | 1 | 3 |
| `M_C_UNION` | 84 | 3 |

Note: raw diagnostic counts rose relative to `1ced6694` because 739 more production functions (`402 -> 1,141`) now parse and are analyzed instead of failing at preprocessing/parsing (`114 -> 45` parse errors).

## Open Gaps (Why `42.07% < 85.00%`)

1. **Heap/ownership & nullable DOM pointers (`cjson`, `parson`, `sds`, `hashmap_c`, `map`, `vec`, `dmt`, `pdjson`):** `134` dirty prod functions call `malloc`/`calloc`/`realloc`/`free` (`M_C_ALLOC`) and hundreds manipulate nullable heap-allocated `T *` / `T **` trees or linked lists (`cJSON *next, *prev, *child`, `JSON_Value *`, `sds` negative header offset `s - hdrlen`).
2. **Generic `void *` APIs & callbacks (`cmp`, `hashmap_c`, `vec`, `map`, `dmt`, `mjson`, `log_c`):** `cmp` passes `void *` through `ctx->read`/`ctx->write` callbacks and performs float/endianness byte reinterpretation (`(char *)&one`, `(uint8_t *)&f`); `vec`/`map`/`dmt`/`hashmap_c` are generic `void *` containers.
3. **Variadics (`12`):** `va_list` / `sdscatprintf` / `mjson` RPC / `log_c`.
4. **Error-only / nested-loop `goto` (`24`), standalone unions (`3`, `unity.c`), opaque address casts (`3`, `pcg-c-basic` demos without `--c-opaque-addresses`), slice pointer arithmetic (`SipHash` `ni + inlen` / `end`), and `AES_CBC_encrypt_buffer` (`Iv = buf` alias).**
5. **Missing generated/external headers (`45` parse errors):** `llhttp.h`/`fixture.h`, `miniz_export.h`, and `cJSON` Unity mock headers are not committed in the pinned repos.
6. **Slime compiler quirk observed during testing:** Passing `mut blk.as_slice()` directly to a nested `mut [u8]` slice-forwarding function fails with `error[E_TYPE_MISMATCH]: call arg 0 expects mut mut [u32], got mut [u32]`, whereas `mut blk[0usize..N]` compiles and executes identically across VM/JIT/Native.

## Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=.slime-local/targets/helium3-z02-c
export SLIME_BIN=/path/to/slime-1ced6694

cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline -p slime-port --bin slime-port
"$CARGO_TARGET_DIR/debug/slime-port" batch c .slime-local/cache/open20/c_dirs.txt \
  -o "$CARGO_TARGET_DIR/open20_out_final" --json > "$CARGO_TARGET_DIR/final_summary.json"
cargo test --locked --offline -p slime-port \
  --test z02_helium3_c_open20 \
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
| `z02_helium3_c_open20` | PASS (4/4; VM/JIT/Native vs `clang -std=c11 -O2`, incl. real `tiny-AES-c` ECB+CBC-dec+CTR & `pcg-c-basic`) |
| `z02_corpus20_parity` | PASS (3/3; C/Go/TS 20-module 4-engine parity) |
| `z02_c_programs` | PASS (3/3) |
| `z02_c_sizeof_and_blood` | PASS (2/2) |
| `z02_c_go_ts_parity` | PASS (3/3) |
| `z02_helium_cgo_ts_parity` | PASS (6/6) |
| `z02_helium2_cgo_ts_parity` | PASS (5/5) |
| `z02_review_delta_cgo_ts_adversarial` | PASS (12/12) |
| `z02_failing_controls` | PASS (6/6) |
| `z02_linked_packages -- --skip blood_` | PASS (22/22) |
| **Total tests run** | **66 / 66 PASS** |
