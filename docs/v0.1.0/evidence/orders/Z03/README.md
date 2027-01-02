# Z03 Evidence — Write Slime in Slime

- **Order:** `Z03` (`docs/v0.1.0/work/Z03.md`), scorecard rows `A01`, `A17`, `A41`
- **Branch:** `v0.1.0/work/Z03-write-slime-in-slime`
- **Assigned base:** `v0.1.0/integration` (`706a95cc2dcc63e234681e77aa4a4ed1f7420807`, merged with `origin/v0.1.0/integration` `d096c975`)
- **Agent / Ledger identity:** `helium-z03`
- **Status:** Real pure-Slime self-hosting compiler (`compiler/`, zero Rust delegation) passes A41 (`stage2 == stage3` byte-for-byte for both generated C11 and Mach-O arm64 executable), 2,646/2,646 exact lexer parity against Rust `slime-syntax`, 2,613/2,646 (98.75%) parser validity parity, 20/20 negative controls, and 32/32 differential execution checks (VM vs native vs Rust, including short-circuiting, `i64::MIN` formatting, and checked overflow traps). **Full parity with the 285k-line Rust compiler and non-C backends remains honestly open** (see *Gaps and Open Targets*).

## Machine and Tool Versions

- **Host:** Apple M5 Max (`arm64`), 18 cores, 128 GiB RAM
- **OS:** macOS `27.3.1` (`Darwin 27.3.0`, build `26C91`)
- **Toolchain:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - `Homebrew clang version 23.1.8`
  - `Node v26.15.1`
  - `Python 3.15.3`

## What Was Built (`compiler/` — 12,039 lines, zero Rust delegation)

| File | Lines | Role |
| --- | ---: | --- |
| `compiler/slime.toml` | — | Package manifest (`slimec` v0.1.0, edition 0.4) |
| `compiler/rt/slime_selfhost_rt.c` | 613 | Standalone ISO C11 + POSIX libc runtime (zero Rust deps): strings, byte slices/vecs, checked integer overflow/div0 traps, bounds checks, `Fs`, `Process`, `Console` |
| `compiler/src/token.slime` | 571 | Exact 36-keyword table, editions `0.4`/`0.5`, trivia kinds, spans, JSON escaping |
| `compiler/src/lexer.slime` | 1,064 | Lossless UTF-8 byte-slice lexer matching `slime-syntax` (`V04`/`V05`, nested `/* */`, doc comments, raw/interpolated strings, radix ints, floats, escapes, Unicode `White_Space`, `E0001`–`E0008`) |
| `compiler/src/ast.slime` | 569 | Flat-arena AST (`NO_NODE = 0xffffffffu32`) and canonical JSON serializer |
| `compiler/src/parser.slime` | 2,368 | Recursive-descent + Pratt parser with recovery, progress guards, `>>` splitting, attributes on items/fields/params/returns, `uses { ... }`, `tasks`/`spawn`/`with`/`par for`, `extern "c" { ... }`, const generics, field `where`, `dyn` types |
| `compiler/src/resolve.slime` | 287 | Multi-file `mod` loader (`foo.slime` / `foo/mod.slime`), cycle detection (`E0212`), duplicate checks (`E0204`), symbol table |
| `compiler/src/check.slime` | 953 | Static type checker (`E0301`, `E0302`, `E0309`, `E0311`), module-scoped function lookup, `impl` methods, builtin/capability signatures, expression type table |
| `compiler/src/borrow.slime` | 655 | Ownership and borrow checker (`E0401`–`E0405`) using `CheckResult.expr_types` and control-flow-sensitive diverging-branch merge |
| `compiler/src/mir.slime` | 1,426 | Typed CFG MIR, AST→MIR lowering (preserving integer radix prefixes), CFG verifier (`E0501`–`E0503`), canonical deterministic printer |
| `compiler/src/backend_vm.slime` | 335 | Pure-Slime MIR CFG interpreter with checked `i32` overflow traps and division/remainder-by-zero traps |
| `compiler/src/backend_c.slime` | 2,658 | Deterministic standalone ISO C11 backend (forward decls, monomorphized `Vec`/`Option`/`Result`/slice/tuple types, module-mangled functions, checked arithmetic traps, `Fs`/`Process`/`Console`) |
| `compiler/src/main.slime` | 333 | CLI driver: `lex \| parse \| resolve \| check \| mir \| run \| emit-c \| build` (defaults `SLIMEC_CC` to `clang`) |
| `compiler/tests/stage_bootstrap.sh` | 207 | Reproducible 3-stage bootstrap, A41 SHA-256 check, 12 negative controls, 5 hand-crafted + 25 generated differential execution tests |
| `crates/slime-cli/tests/z03_stage_oracle.rs` | 341 | Independent Rust oracle comparing `slime_syntax::lex_with_edition` and `parse_with_edition` against `Z03_SLIMEC` across all tracked `*.slime` files |

## Exact Verification Commands

```sh
cargo build --locked --offline --release -p slime-cli
SLIME="$CARGO_TARGET_DIR/release/slime" SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh
Z03_SLIMEC="$PWD/.z03_stage_verify/s2/slimec" cargo test --locked --offline --release -p slime-cli --test z03_stage_oracle -- --nocapture
```

## Real Bugs Found and Fixed During Verification

1. **Infinite loop in `parser.slime`** on `apps/apex_vela/shade/src/lib.slime:29` (`@builtin(position) clip: vec4`): `parse_struct_item` lacked attribute skipping and a progress guard. Fixed by parsing attributes on fields/variants/params/returns and adding `p.pos == before` progress guards to parser loops.
2. **Generic `Option<T>` / `Result<T, E>` enum tags in `backend_c.slime`**: `find_enum_tag` matched only exact `"Option"` / `"Result"`, giving `Err` and `Some` tag `0u`. Fixed with `starts_with("Option<")` / `starts_with("Result<")` plus `None` pattern handling in `emit_pat_cond` and `emit_pat_binds`.
3. **Dropped void tail expressions in `backend_c.slime`**: `emit_block_stmts` returned tail expressions without emitting them when `expected == "()"`, dropping calls like `buf.push(0u8)` and `bind_var(...)`. Fixed in `emit_block_stmts`, `.If`, and `.Match`.
4. **Diverging arms, `infer_ty` on locals, `String == str`, `str.contains`, `Result<(),IoError>`**: fixed `is_diverging_expr` guards (no `tmp = 0;` / `return 0;`), `_Noreturn` on `slime_trap`/`slime_process_exit`, `infer_ty` `.Path`/`.If` (fixing undeclared `sl_t_s`), `emit_bin_op_c` with separate `(lt, rt)` using `slime_string_val_as_str`, `slime_str_contains` in runtime, and `Ok(())` initializer for `slime_res_unit`.
5. **Self-check false positives in `check.slime` & `borrow.slime`** (46 → 0): scoped `lookup_fn_sig` by `cur_mod` (`push_stmt` arity clash), narrowed `cap_call_ret` so instance methods on `String`/`Vec` resolve via `builtin_method_ret`, permitted integer shift counts of different widths, wired `CheckResult.expr_types` into `borrow.slime`, and excluded diverging branches from post-`if`/`match` move merges.
6. **Differential test catches**:
   - `mir.slime` dropped `IntBase.prefix()` (`0x55` evaluated as decimal `55` in `backend_vm.slime`), caught by `bits` differential test.
   - `backend_vm.slime` used unchecked `i64` arithmetic instead of trapping `i32` overflow on `gen_17`, caught by the 25-program generated differential suite (`traps=3`).
   - `backend_c.slime` spilled non-`mut` call-site arguments passed to `mut` params (note: Slime's `borrow` enforces `E0406` at call sites).

7. **Round 2 adversarial review fixes (`#135`):**
   - Lowered `&&` and `||` in `mir.slime` to short-circuiting CFG branches (`Branch` → `short_bb` / `rhs_bb` → `join_bb`).
   - Added checked negation (`slime_neg_i8`/`i16`/`i32`/`i64`) and checked `i8`/`i16`/`u16` arithmetic in `slime_selfhost_rt.c` + `backend_c.slime`, and changed `slime_rem_i32`/`i64` to trap on `INT_MIN % -1` (matching Rust).
   - Added all-width integer bounds checking (`i8`/`u8`/`i16`/`u16`/`i32`/`u32` + `i64` min/`-1`) across `neg`/`add`/`sub`/`mul`/`div`/`rem` in `backend_vm.slime`, plus safe `i64::MIN` formatting in `val_to_string`.
   - Made `--edition` strictly reject values other than `0.4`/`0.5` (`rc=2`) and gated `emit-c` and `build` on both `check_program` and `borrow_check_program` diagnostics.
   - Freed pipe stdout/stderr buffers in `slime_process_child_pipe_free`.

## Results (Before → After)

| Check | Before | After |
| --- | --- | --- |
| `stage2.c` == `stage3.c` (SHA-256) | Failed `clang` (20 errors) | **IDENTICAL** (`9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be`) |
| `stage2` == `stage3` binary (SHA-256, `s2/slimec` vs `s3/slimec`) | Not built | **IDENTICAL** (`552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff`) |
| `stage2 check compiler/src/main.slime` | 46 false positives (`E0301`/`E0309`/`E0401`) | `{"modules":11,"diags":[]}` (`rc=0`) |
| Corpus lexer parity (`z03_stage_oracle`) | Hung on `apps/apex_vela/shade/src/lib.slime` | **2,646 / 2,646 exact JSON match (0 failures)** (Round 1; `lexer.slime` unchanged in Round 2) |
| Corpus parser validity agreement (`z03_stage_oracle`) | 2,486 / 2,646 (93.95%, 160 mismatches) | **2,613 / 2,646 (98.75%, 33 mismatches)** (Round 1; `parser.slime` unchanged in Round 2) |
| Negative controls (`stage_bootstrap.sh`) | Not run | **20 / 20 pass** (`E0003`, `E0101`, `E0202`, `E0301`, `E0302`, `E0309`, `E0401`–`E0405`, `emit-c`/`build` gating, invalid `--edition`, `i32_min` neg/div/rem traps, `u8` overflow trap, `i32` add overflow trap) |
| Differential VM vs native vs Rust (`stage_bootstrap.sh`) | `bits` hex mismatch; `gen_17` missed `i32` overflow trap; 7 review findings | **7 / 7 hand-crafted (incl. `short_circuit`, `i64_min_fmt`) + 25 / 25 generated pass (3 traps matched)** |

### Front-End Sweep on `std/`, `packages/`, and `examples/` (`stage2`)

| Directory | Total files | `parse` ok | `resolve` ok | `check` ok |
| --- | ---: | ---: | ---: | ---: |
| `std/*.slime` | 56 | 44 | 44 | 4 |
| `packages/*/src/*.slime` | 64 | 63 | 63 | 27 |
| `examples/*.slime` | 8 | 7 | 7 | 0 |

## Size and Speed

| Metric | Rust seed (`release/slime`) | Stage 1 (Rust→LLVM) | Stage 2 / Stage 3 (`slimec`, C11→clang `-O2`) |
| --- | ---: | ---: | ---: |
| Binary size | `31,639,728 B` (30.17 MiB) | `1,095,768 B` (1.04 MiB) | `356,552 B` (348.2 KiB) |
| Generated C11 size | — | — | `905,562 B` (884.3 KiB) |
| Full self-build time | — | `4.945 s` (seed→Stage 1) | `2.245 s` (S1→S2), `2.250 s` (S2→S3) |
| `check compiler/src/main.slime` | `0.1249 s` | — | `0.0601 s` |
| `mir compiler/src/main.slime` | — | — | `0.0299 s` |
| `lex compiler/src/main.slime` | N/A (`rc=2`, no `lex` CLI cmd) | — | `0.0073 s` |

*Note:* Size and speed numbers are not apples-to-apples with full-compiler replacement because `slimec` is 12,039 lines without Cranelift/LLVM/Wasm/GPU/LSP/incremental DB.

## Gaps and Open Targets (Honest Accounting — No Nerfs)

1. **Full Rust compiler scope (A01):** The 9 core Rust crates total `285,371` lines (`924,946` lines across all `crates/*/src`). This order implements an independent, self-hosting 12,039-line compiler under `compiler/` (not a 285k-line port). Rust remains the reference compiler until Z04.
2. **Remaining parser validity mismatches (`33 / 2,646`):** Includes `apps/slime_asteroids/main.slime`, `bench/v008/semantics/pass/records.slime`, `conformance/cases/feature/{caps_uses_with,clock_replay_fixture,generics_comptime,gpu_workgroup_memory,refusal_gpu_divergent_barrier}.slime`, `examples/02_particle_arena.slime`, and Rust-syntax probe files carrying a `.slime` suffix under `experiments/v010/e09/`.
3. **Semantic/type/borrow/MIR parity on the full corpus and packages:** `check` currently passes `4/56` `std/`, `27/64` `packages/`, and `0/8` `examples/` (missing full generic instantiation, trait resolution, module re-exports, payload enums in `backend_c.slime`, closures, `for`-in lowering, `E0406` call-site `mut` enforcement, and field-granular NLL).
4. **Backends & tooling not yet self-hosted:** Cranelift JIT, LLVM native IR, Wasm32, GPU (WGSL/Metal/PTX/Vulkan/D3D12), LSP server, and incremental query DB.
5. **A17 (100k-line edit latency):** Incremental query database is not yet implemented in `compiler/`, so 100k-line interactive edit latency is open.
6. **Cross-platform bootstrap & A41 reproducibility:** Verified on macOS arm64 (`Darwin 27.3.0`) only. Linux x86_64/arm64 and Windows x86_64 runs remain open.
7. **Binary reproducibility note:** `stage2` and `stage3` match byte-for-byte when built with the same output basename (`s2/slimec` vs `s3/slimec`). Different basenames on macOS arm64 cause `ld64` to embed the basename in the ad-hoc `LC_CODE_SIGNATURE` and recompute `LC_UUID`.

## Wave 1J Addendum (`v0.1.0/feat/w1j-z01-z02-z03`, base `9d753c4b`)

1. **`compiler/src/parser.slime`:**
   - Parsed optional default struct field expressions (`= expr`, clearing `examples/02_particle_arena.slime` `@params` structs).
   - Preserved all comma-separated `for a, b, c in iter` patterns by wrapping multi-pattern headers into a `.Tuple` `PatNode` (fixing `examples/04_landing_flight.slime`).
   - Captured closure parameter names (`|x, y| ...`) into `p.ast.strs` (`node.list_start`/`node.list_len`).
   - Parsed `@storage(read_write)` into `AttrFlags.is_storage_rw` and marked those parameters `ParamMode.Mut` (keeping `@storage(read)` and ordinary immutable bindings strictly `E0402`).
2. **`compiler/src/check.slime`:**
   - Untyped float literals now type as `"float"` (symmetric with `"int"`), unifying with `f16`/`bf16`/`f32`/`f64`.
   - Added vector/matrix scalar math (`vec2`/`vec3`/`vec4`/`vec2u`/`vec3u`/`vec4u`/`vec2i`/`vec3i`/`vec4i` with scalars, `mat4 * vec4 -> vec4`).
   - Added `[T; N]` vs `[T]` element compatibility and element-type inference hints for `.Array` literals.
   - Bound closure parameter names in `.Closure` scope.
   - Substituted generic function return type parameters from call arguments (`subst_fn_ret_ty` / `lookup_fn_sig_args`, fixing `clamp_ord<T: Ord>(...) -> T`).
   - Added `is_struct_name(prog, ns)` and missing built-in capability/stdlib namespaces (`Clock`, `Net`, `SockAddr`, `TcpListener`, `TcpStream`, `Tape`, `Gpu`, `Audio`, `Http`, `Db`, `table`, `columns`, `mat4`, `vec2`, `vec3`, `vec4`, `vec2u`, `vec3u`, `vec4u`).
3. **`compiler/src/borrow.slime`:**
   - Avoided treating `.Index` of a known non-slice/non-`str` `@copy` value (e.g. `let b = bodies[i]` for `@copy struct Body2D`) as a borrowed view of the container, while keeping `E0403` strictly active for `as_str`/`as_bytes`/`as_slice`/`as_view`, slice ranges, and non-copy indexed values.
4. **Verified (exit 0, macOS `arm64`, `clang 23.1.8`, reusable release Rust seed):**
   - `stage_bootstrap.sh`: **`ALL Z03 BOOTSTRAP CHECKS PASSED`**
     - `stage2.c` == `stage3.c`: `851643af5ed36824bba156c1819713ea7da9a9bce0fb6981a5f29420f2fd03f5` (`920,112 B`)
     - `stage2` == `stage3`: `9e4fe76ceab9866e8fc8d65f682a728db7a9604bce5a48e335c8733bc53e2184` (`356,776 B`)
     - `stage2_self_check`: `{"modules":11,"diags":[]}`
     - Negative controls: **20/20 pass** (incl. `E0402`, `E0403`, traps); differential tests: **7/7 hand-crafted + 25/25 generated (traps=3)**.
   - Front-end `slimec check` sweep (before -> after):
     - `examples/*.slime`: `0/8` -> **`8/8`** (every example `{"modules":1,"diags":[]}`!)
     - `std/*.slime`: `4/56` -> **`30/57`**
     - `packages/*/src/*.slime`: `27/64` -> **`99/133`**
5. **Still open (honest status):** full `z03_stage_oracle` corpus parse sweep across all ~3,000 tracked `*.slime` files (34 pre-existing parse mismatches not re-run in this pass), remaining `std/` (27) & `packages/` (34) files, self-hosted `E0406`/generics/traits/closures codegen, non-C backends (Cranelift/LLVM/Wasm/GPU), LSP, incremental DB (`A17`), and Linux/Windows bootstraps.

## Wave 4A Addendum (`v0.1.0/feat/w4a-z03-selfhost`, base `eb366bff`)

1. **`compiler/src/parser.slime`:**
   - Added `||` (`.PipePipe`) to `is_uncond_bin_cont` so multi-line `if`/`while` conditions starting continuation lines with `||` parse cleanly (`std/http.slime`, `packages/game_sdk/src/rayquery.slime`).
   - Fixed nested generic closing in `parse_type_args` and `parse_type_params` (`if p.pending_gt || !eat(toks, mut p, .Comma) { break }`), unblocking `Chan<Vec<u8>>, max_chunk_bytes: usize` in `std/io_stream.slime`.
   - Parsed const-generic integer literal type arguments (`Ring<f32, 4>`) in `parse_type_args` (`packages/dsp_ring/src/lib.slime`).
   - Accepted optional `mut` modifier on struct-pattern fields (`let ErrorTrace { cause, mut steps, ... } = self` in `std/result.slime`).
   - Made `take` in `parse_call_args` contextual so identifiers named `take` (`Ok(take)`, `self.pos += take` in `std/stream.slime`) remain valid expressions.
   - Parsed `comptime for ...` alongside `par for ...` and added dynamic `obj.(expr)` comptime field access (unblocking all 8 `comptime` `std/*.slime` modules: `cli`, `msgpack`, `protobuf`, `serde`, `toml`, `wire`, `xml`, `yaml`).
   - Parsed `(forall x: u8, ...)` test header parameters into `Item.params_start`/`params_len`.
2. **`compiler/src/check.slime`:**
   - Bound `forall` test parameters in `.Test` scope and `ty_params` in `check_fn` scope (clearing `undefined name x` in `color_oklab` and sibling packages).
   - Added `strip_enum_variant_prefix` so enum payload struct-literal variants (`JsonEvent.ObjectKey { ... }`, `CsvEvent.Record { ... }`) type as their enclosing enum.
   - Generalized `tys_compatible` with recursive tuple element unification, recursive generic argument unification (`Map<K,V>`, `Set<T>`, `Result<T,E>`, `Deque<T>`, `OrderedMap<K,V>`, `SlotMap<T>`, `StaticVec<N>`), unparameterized generic head matching, and single-uppercase type-parameter matching inside generic arguments.
   - Added `"Tls"` to recognized built-in capability namespaces.
3. **`compiler/src/borrow.slime`:**
   - Added `callee_requires_mut` enforcing **`E0406`** when a `.Call` omits `mut` at the call site for a user-defined function parameter declared `mut` (verified negative `e0406` and positive `e0406_ok` controls while preserving `E0402` and `E0405`).
4. **Added `compiler/tests/w4a_selfhost_checks.sh`** exercising `E0406` negative/positive controls plus real `std/` and `packages/` `parse` and `check` targets.
5. **Verified (exit `0`, macOS `arm64`, `clang 23.1.8`, reusable release Rust seed):**
   - `stage_bootstrap.sh`: **`ALL Z03 BOOTSTRAP CHECKS PASSED`**
     - `stage1_bytes=1,128,808` (`4.161 s`)
     - `stage2_bytes=373,400`, `stage2_c_bytes=933,798` (`2.418 s` S1→S2, `2.465 s` S2→S3)
     - `stage2.c` == `stage3.c`: `852acc315e7245cf9ff04fb295937376cb556513c0c4207fbfa8ca52f0d62f81`
     - `stage2` == `stage3`: `ef49a97a5b1e29638a84a32f29ef100d40d3d7392c80f07427ecf2eb911451e7`
     - `stage2_self_check`: `{"modules":11,"diags":[]}`
     - Negative controls: **20/20**; differential execution: **7/7 hand-crafted + 25/25 generated (traps=3)**.
   - `review_aspen_adversarial.sh`: **`SUMMARY: pass=14 fail=0`**.
   - Front-end sweep (`stage2`, before Wave 4A -> after Wave 4A):
     - `parse` `std/*.slime`: `45/57` -> **`56/57` (`98.2%`)** (only 1 remaining: `E0108` chained comparison)
     - `parse` `packages/*/src/*.slime`: `133/135` -> **`135/135` (`100.0%`)**
     - `parse` `examples/*.slime`: `8/8` -> **`8/8` (`100.0%`)** (**`199/200` total = `99.5%`!**)
     - `check` `std/*.slime`: `30/57` -> **`44/57` (`77.2%`)** (`+14`)
     - `check` `packages/*/src/*.slime`: `100/135` -> **`111/135` (`82.2%`)** (`+11`)
     - `check` `examples/*.slime`: `8/8` -> **`8/8` (`100.0%`)**
6. **Honest open items (not implemented in Wave 4A):**
   - Payload enums (`enum E { A(i64), B(str) }` + `match` destructuring) and `for x in iter` / range lowering in `compiler/src/{mir,backend_c,backend_vm}.slime` remain open for a follow-on PR.
   - `1` remaining `std/*.slime` parse mismatch (`E0108` chained comparisons), `13` remaining `std/*.slime` `check` items (`f32`/`Chan`/`N` builtins, `E0403` false positives on generic slice/index reads, `E0406`, `from_utf8`), `24` remaining `packages/*/src/*.slime` `check` items, full `z03_stage_oracle` corpus re-run, non-C backends, incremental DB (`A17`), and Linux/Windows bootstraps.

### Round 2 Review Fixes (PR #590)

1. **`compiler/src/check.slime` (nominal generic soundness):** Threaded `prog: ResolvedProgram` into `tys_compatible` / `tys_compatible_inner` (5 call sites). `is_generic_type_param(prog, t)` now rejects declared struct/enum names (`!is_struct_name && !is_enum_name`), and unparameterized generic head matching now requires `item_has_ty_params(prog, eh)`. `Vec<A>` assigned to `Vec<B>` now fails with `E0301`.
2. **`compiler/src/check.slime` (no type-param value leak):** Removed the unsound `bind_var(..., "usize", false)` loop over `ty_params` in `check_fn`. `fn leak<T>(x: i64) -> usize { T }` now fails with `E0302`. Trade-off (honest): 4 `comptime for f in T.fields` stdlib modules (`std/cli.slime`, `std/toml.slime`, `std/xml.slime`, `std/yaml.slime`) still pass `parse` and now report `E0302: undefined name T` in `check` until comptime type-name binding is implemented properly.
3. **`compiler/src/borrow.slime` (module-isolated `E0406` callee lookup):** Added `cur_mod: String` to `BorrowCtx` (set in `borrow_check_program`). `callee_requires_mut` now resolves `.Fn` strictly inside `cur_mod` first, then only `.Fn` items explicitly imported via `cur_mod`'s `.Use` statements (eliminating cross-module name contamination).
4. **`compiler/src/parser.slime` (contextual `take` calls):** Removed `.LParen => true` from `is_mod` in `parse_call_args` so `id(take(1i64))` and `id((take(2i64)))` parse `take(...)` as normal calls.
5. **`compiler/tests/w4a_selfhost_checks.sh`:** Added all 4 Round 2 soundness checks (`r2_ab` -> `E0301`, `r2_leak` -> `E0302`, `r2_mod_isolation`, `r2_take_call`), kept `std/{cli,toml,xml,yaml}.slime` in `parse`, and removed them from `check`.
6. **Verified (exit `0`, macOS `arm64`, `clang 23.1.8`, reusable release Rust seed):**
   - `stage_bootstrap.sh`: **`ALL Z03 BOOTSTRAP CHECKS PASSED`**
     - `stage1_bytes=1,128,808`, `stage2_bytes=373,496`, `stage2_c_bytes=937,877`
     - `stage2.c` == `stage3.c`: `6537f3b5cb8c6735711f6db3d9ca9bc22a37d148255e924323f1fb5e0d9e8da9`
     - `stage2` == `stage3`: `a883b3513513df8c0e7cce542b58de6b8d8ff33c04c85ac7ff32f00d842938b7`
     - `stage2_self_check`: `{"modules":11,"diags":[]}`
     - Negative controls: **20/20**; differential execution: **7/7 hand-crafted + 25/25 generated (traps=3)**.
   - `review_aspen_adversarial.sh`: **`SUMMARY: pass=14 fail=0`**.
   - `w4a_selfhost_checks.sh`: **`ALL W4A SELFHOST CHECKS PASSED`** (incl. `r2_ab`, `r2_leak`, `r2_mod_isolation`, `r2_take_call`).
   - Round 2 front-end sweep (`stage2`):
     - `parse`: `std` **`56/57`**, `packages` **`135/135`**, `examples` **`8/8`** (`199/200` total)
     - `check`: `std` **`40/57`** (`-4` honest `comptime T.fields` trade-off), `packages` **`111/135`**, `examples` **`8/8`**

## Wave 4A-2 Addendum (`v0.1.0/feat/w4a2-z03-enums-for`, base `fcd427de`)

Scope: `compiler/` and this file only. Machine and tools as above (macOS `arm64`, `clang 23.1.8`, Rust seed `slime 0.0.10` release build).

### Problems proven first (integration base `fcd427de`)

- `for` loops were not lowered anywhere: `mir.slime` had no `.For` arm and `backend_c.slime` fell through to `_ => "0"`, so every loop body was silently dropped. The `for_range` probe printed `0|0|0|0|0|0` on the VM and natively; Rust prints `25|15|0|255|6|84|15`.
- Payload enums did not work: `Val.Num(21i64)` was emitted as C `0` (a clang type error), C enums were `{ uint32_t tag; }` with no payload, patterns such as `Val.Pair(x, y)` looked up the tag as `0`, payload bindings were never declared, and the VM stopped with `non-exhaustive match`.
- Match arm guards (`if ...`) were ignored by both MIR and the C backend.
- The VM ran scalars only. It silently ignored `StoreField`/`StoreIndex` and returned `()` for struct, tuple, array, field, index, and method rvals.
- The checker stored expression types at module-local indices in the concatenated table, so types from every module after the first were lost or overwrote the first module's entries.
- `E0406` through `use` never fired: the `use` branch compared the whole path (`a.{foo}`) with the callee name, so `use a.{foo}; foo(x)` (missing `mut`) passed (`{"modules":3,"diags":[]}` on the base binary).
- The base binary on the new `w4a2_enums_for_checks.sh` stops at its first case (`non-exhaustive match`).

### What changed

1. **`mir.slime` / `backend_vm.slime` (VM engine):**
   - `Enum.Var(args)` / `Enum.Var` / `Some`/`Ok`/`Err` lower to `EnumLit`. `String.from` and `Vec.new` lower to namespaced calls.
   - Bindings are recursive (`bind_pat_val`) over identifiers, tuples, and payloads. Refutable sub-patterns (`.In(.A(0i64))`, `.Line(0i32)`) are short-circuit CFG checks, so a payload is read only after its tag matched. Match guards branch to the next arm when false.
   - `lower_for` handles `lo..hi`, `lo..=hi`, `[T; N]`, `[T]`, and `Vec<T>`. The induction variable advances before the body runs, so `continue` re-enters the header and an inclusive range ending at the type maximum (`250u8..=255u8`, `..=i64::MAX`) never overflows.
   - A `comptime for` traps with an explicit message. It needs compile-time unrolling, which the self-hosted backends do not implement.
   - VM values gain aggregates (`Agg` with `kids`) for structs, payload enums, tuples, arrays, and `Vec`. It now handles field, index (bounds checked), struct, tuple, and array literals, `StoreField`, `StoreIndex`, `len`, `push`, and checked `to_<int>` conversions (these trap out of range, as Rust `slime` does). Anything unsupported is an explicit error, never a silent default.
2. **`backend_c.slime` (native engine):**
   - Payload enums are real C structs: a tag plus one slot `v<variant>_<i>` per payload field. Constructors coerce each argument to its declared type. An unknown variant emits an undeclared identifier so the build fails loudly.
   - Pattern conditions test the tag first, then `&&` each refutable payload sub-pattern. Bindings use the declared payload types. Struct-like variant literals are supported.
   - A match with guards runs its arms behind a `matched` flag, so the guard sees the arm's bindings and falls through when false, and traps if nothing matched.
   - `emit_for` mirrors the MIR lowering. Fixed-size array literals (`[a, b]`, `[v; N]`) and array typedefs were never emitted before; both are now.
   - Function bodies are emitted before the type definitions, so inferred types get typedefs. Arrays, tuples, options, results, structs, and payload enums are emitted once every by-value dependency is complete, so an enum carrying a later-declared struct compiles.
3. **`check.slime` + `parser.slime` (soundness):**
   - The parser marks `comptime for`. `T` is accepted only as the receiver of `.fields` inside a `comptime for`, and only when `T` is a declared type parameter. Field descriptors (`f.name`, `f.ty`) are typed `str`. `fn leak<T>(x: i64) -> usize { T }`, a runtime `for f in T.fields`, and `comptime for f in U.fields` (with `U` undeclared) all still fail `E0302`.
   - `for` binds a typed element: the range bound type (with mismatched bounds reported as `E0301`), the `Vec<T>` element, or the array element. Payload pattern bindings get the declared field types.
   - Expression types go to `ty_off + eid`, one slot range per module.
   - `const N: T` generic parameters, including those declared on `impl`, are bound as immutable values of type `T`.
   - Primitive types are namespaces only as method receivers (`f32.from_bits`, `str.from_utf8`). A bare `f32` is still `E0302`. `module.func(args)` is resolved in that module, with an arity check (`E0309`) and `E0302` for a missing function. `String.from_utf8` returns `Result<String,str>`, as `std/str.slime` declares.
   - Nested array element types split at the top-level `;` (`[[f64;4];4]` used to become `f6`).
4. **`borrow.slime`:** `callee_requires_mut` expands `use` paths, including nested groups (`{b.{foo}}`, `crate.a.{foo}`), and checks only the `.Fn` declared in the imported module. This addresses `reviewer-aspen`'s note in `#746`.
5. **Tests:**
   - New `compiler/tests/w4a2_enums_for_checks.sh` (**34 checks**).
     - Six programs must give identical stdout on the VM, the native build, and Rust `slime run`, and match the expected text.
     - Two trap cases must exit non-zero on all three engines.
     - It includes checker controls (`E0302` / `E0301` / `E0406` negatives and positives).
   - `w4a_selfhost_checks.sh` checks `std/{cli,toml,xml,yaml}.slime` again.

### Verification (exit `0`)

```sh
SLIME="$SEED" SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh
SLIME="$SEED" Z03_SLIMEC="$PWD/.z03_stage_verify/s2/slimec" bash compiler/tests/w4a2_enums_for_checks.sh
Z03_SLIMEC="$PWD/.z03_stage_verify/s2/slimec" bash compiler/tests/w4a_selfhost_checks.sh
SLIME="$SEED" Z03_SLIMEC="$PWD/.z03_stage_verify/s2/slimec" bash compiler/tests/review_aspen_adversarial.sh
SLIME="$SEED" Z03_SLIMEC="$PWD/.z03_stage_verify/s2/slimec" bash compiler/tests/w4a_review_aspen_adversarial.sh
```

- `stage_bootstrap.sh`: **`ALL Z03 BOOTSTRAP CHECKS PASSED`**
  - `stage2.c` == `stage3.c`: `e097fbe7d4a8c7eb9ee79f5331bf63d7f62b80e678ba9dd7286eb0eac0cb8a48` (`1,067,149 B`)
  - `stage2` == `stage3`: `6b1063e561d18e81808a934a09d1ee51844e53b729b0ac0ead4944d0886f529d` (`424,456 B`)
  - `stage2_self_check`: `{"modules":11,"diags":[]}`
  - Negative controls: 20/20. Differential: 7/7 plus 25/25 generated (`traps=3`).
- `w4a2_enums_for_checks.sh`: **`SUMMARY: pass=34 fail=0`**
  - Programs identical on VM, native, and Rust: `enum_basic` `0|42|7|5|7|9|10`, `enum_guard` `100|242|7|1004|15|-1`, `enum_nested` `1000|12|42|7|-7`, `for_range` `25|15|0|255|6|84|15`, `for_bounds` `9223372036854775807|3|19|8|-1|5|1`, `for_collections` `456|10|42`.
  - Traps on all three engines: `for_body_overflow`, `enum_payload_overflow`.
- `w4a_selfhost_checks.sh`: all passed. `review_aspen_adversarial.sh`: **14/14**. `w4a_review_aspen_adversarial.sh`: **15/15**.
- The Rust seed checks the compiler cleanly (`slime check compiler/src/main.slime`: 0 errors).

### Front-end sweep (`stage2`, `packages/` now has 150 source files)

| Set | `parse` before → after | `check` before → after |
| --- | ---: | ---: |
| `std/*.slime` | 56/57 → 56/57 | **40/57 → 49/57** |
| `packages/*/src/*.slime` | 150/150 → 150/150 | **126/150 → 131/150** |
| `examples/*.slime` | 8/8 → 8/8 | 8/8 → 8/8 |

- **Newly passing:** `std/{cli,toml,xml,yaml,msgpack,protobuf,wire,simd,str}`, `packages/{bootstrap_tools,ml,tensor(layout),ui_kit,web}` (lib / layout).
- **Newly failing:** none.

### Cost

| Metric | Base `fcd427de` | This change |
| --- | ---: | ---: |
| `stage2` binary size | `373,496 B` | `424,456 B` (+13.6%, the new lowering, VM, and C emission code) |
| `stage2` generated C | `937,877 B` | `1,067,149 B` |
| `check compiler/src/main.slime` (median of 15) | `0.0203 s` | `0.0220 s` |
| `mir compiler/src/main.slime` (median of 15) | `0.0202 s` | `0.0306 s` (enum names copied into every function's lowering context) |
| Self-build S1→S2 / S2→S3 | `2.161 s` / `1.935 s` | `2.227 s` / `2.185 s` |

`slimec` is not one of the guarded release binaries. The growth is the price of the new features and is recorded here rather than hidden.

### Still not true (open)

- `comptime for` is type-checked but not unrolled by the self-hosted backends. It traps with an explicit message.
- Const generic values (`N`) and module-qualified calls (`m.f(...)`) pass `check` but are not lowered by the MIR or C backends.
- Indexing in the C backend still has no bounds check (pre-existing; the VM does check). C `to_<int>` conversions still truncate where the VM and Rust trap (pre-existing).
- Still failing `check`:
  - 8 `std` files (`E0403` view false positives in `collections`, `ordered_map`, `ring`, `slotmap`, `smallvec`; `Chan` / `E0401` in `http`; chained comparisons `E0108` in `serde`; `E0406` in `ui`).
  - 19 `packages` files.
- Full `z03_stage_oracle` corpus re-run, the non-C backends, the incremental DB (`A17`), and Linux/Windows bootstraps are still open.

## January 1, 2027 follow-up on checked execution and module calls

Implementation `8069719d9cda607ce21f935a45b6dfc6ac3b64ba` against
`68a02adc`. Apple silicon macOS, Clang 23.1.8, Python 3.15.3.
The Rust seed is the optimized Slime 0.0.10 CLI built from `34fcce2f`.
This is partial implementation evidence for A01 and A41. A17 and full
stage parity remain open.

### Changes and controls

- Native indexing and sub-slicing now check bounds for arrays, vectors,
  strings and slices. Generated code checks UTF-8 boundaries for text.
  Integer conversions through 64 bits check mathematical range before
  narrowing. The native backend braces the statements of a short-circuit
  operand so an untaken match cannot trigger an invalid read.
- The MIR interpreter supports slices, byte views and mutable local call
  arguments. Qualified calls resolve to the requested public function,
  including same-named functions in sibling modules. Local shadowing
  preserves normal method dispatch. An edition 0.5 package runs on all
  three engines. The loose-file Rust invocation without that manifest
  gave E0323, so package-mode comparison matters here.
- Generic Copy and Ord bounds survive parsing. The borrow checker tracks
  the bounds by declaration, checks generic arguments for copyable
  structures, and distinguishes writable view projections from rebinding.
- Proof commits `50da4b80`, `87919fe8`, `690da167`, `5b68d161` and
  `aa6dde7f` precede their fixes. Valid index and cast boundaries passed
  before the changes. The original native backend failed eleven trap
  cases and could not compile the array slice. Its guarded match trapped
  even when the right side was unreachable. The original VM rejected
  qualified calls, while generated C could return zero. The mutable
  argument case printed 3 instead of 8. The checker rejected five
  library cases, while the unconstrained and non-copy controls correctly
  diagnosed live views.

### Reproduction

Run in a fresh checkout with the seed CLI in SLIME. For the optional
before/after sweep, PREVIOUS names a stage 2 build of the base.

```sh
"$SLIME" check compiler/src/main.slime
SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/.z03_stage_verify/s2/slimec"
python3 -B -m unittest compiler/tests/copy_bounds.py compiler/tests/module_calls.py compiler/tests/checked_access.py
bash compiler/tests/w4a2_enums_for_checks.sh
python3 - <<'PY'
import glob, os, subprocess
for pattern in ("std/*.slime", "packages/*/src/*.slime", "examples/*.slime"):
    files = sorted(glob.glob(pattern))
    for exe in (os.getenv("PREVIOUS"), os.environ["Z03_SLIMEC"]):
        if exe:
            failed = [p for p in files if subprocess.run([exe, "check", p], capture_output=True).returncode]
            print(pattern, len(files) - len(failed), len(files), failed)
PY
```

The Rust check, all 15 new test methods (4.165 s), 34 prior enum/loop
checks, bootstrap controls, seven differential programs and all 25
generated cases including three traps passed. Stage 2 and stage 3 each
checked the compiler without diagnostics. Bootstrap log SHA-256
`6464bcccd2fc5489dcfcafa971e28e3f329f1977cf12c1be7ee3bc1dce83b3d6`.

| Artifact | Base bytes | New bytes | Stage 2 and 3 SHA-256 |
| --- | ---: | ---: | --- |
| C source | 1,067,149 | 1,216,557 | `b10c756b873000011a41949ee7e7bf5e3326c2c0783f975fcc21cb00f5c36294` |
| Binary | 424,456 | 457,992 | `8272e5ab3f89953a5122dc5a875c115da02cb26fbba720355a48b2ec348de10b` |

The seed build took 5.314 s. The two self-builds took 2.517 s and
2.503 s. These are single runs, with no performance qualification implied.

### Remaining work

The same checkout improved from 49/57 to 54/57 standard-library files
and from 132/151 to 134/151 package sources, with 8/8 examples retained.
No previously passing source regressed. These are check-only counts.
The remaining standard-library failures are http, serde and ui.
Seventeen package sources still fail in dataframe, dispatch_live,
dsp_ring, edge_science, game_sdk, media, scene_3d and tensor.
The VM still represents integers as i64 and lacks general floating-point
execution. The largest u64 and floating conversion tests compare native
output with the Rust VM. General mutable projections in VM calls, generic
specialization, compile-time field expansion, the full corpus and other
backend ports, cross-OS proofs and retirement of Rust remain open.

## January 1 follow-up to review of 6866e159

The implementation through `dce088d4` fixes the order-dependent Copy
decision and the invalid float conversion that returned the original
submission. The check now resolves the nominal declaration through local
names, scoped imports and the parent module. Generic parameters shadow
nominals. The move analysis checks backedges, records exits separately and
keeps the original owner of a sliced view. Free functions and methods have
separate lookup. Generic field and variant descriptors now type check
through nested reflection loops.

The interpreter preserves unsigned values above the signed maximum and
executes floating arithmetic, comparison and checked conversions. The C
runtime and emitter gained matching arithmetic, floating rendering and
conversion checks. The regression programs compare with independently
specified results, including required diagnostics and traps.

Proof commits `ca978104`, `ec1c186c`, `d679bc80`, `16005e72`, `1bb8b324`,
`4ef9ffe1` and `d349e08c` preceded their fixes. The original compiler
failed twelve numeric cases, accepted an unrelated module's Copy marker
and accepted an unsupported f64 to i8 method. Before the final parent
lookup and loop fix, a grouped super import incorrectly failed E0403
and an inner break suppressed E0404 on an outer backedge.

### Focused reproduction

Darwin 27.3.0 arm64, Homebrew clang 23.1.8, Python 3.15.3 and the same
Rust seed at `34fcce2f`. Run from the repository root with SLIME pointing
to the seed. Set PREVIOUS to the stage 2 compiler from `6866e159` to
include the baseline in the sweep. The separate wire package check uses
a sibling checkout of `574c0a5b`.

```sh
"$SLIME" check compiler/src/main.slime
mkdir -p target/z03
export Z03_WORK=target/z03/final
SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh >target/z03/bootstrap.log 2>&1
shasum -a 256 target/z03/bootstrap.log
export Z03_SLIMEC="$PWD/target/z03/final/s2/slimec"
python3 -B -m unittest compiler/tests/copy_bounds.py compiler/tests/module_calls.py compiler/tests/checked_access.py compiler/tests/reflection_checks.py
bash compiler/tests/w4a2_enums_for_checks.sh
python3 - <<'PY'
import glob, os, subprocess
for pattern in ("std/*.slime", "packages/*/src/*.slime", "examples/*.slime"):
    files = sorted(glob.glob(pattern))
    for exe in (os.getenv("PREVIOUS"), os.environ["Z03_SLIMEC"]):
        if exe:
            failed = [p for p in files if subprocess.run([exe, "check", p], capture_output=True).returncode]
            print(pattern, len(files) - len(failed), len(files), failed)
PY
for f in $(git -C ../jan-ecosystem diff --name-only 68a02adc 574c0a5b | grep '^packages/.*/src/'); do
    "$Z03_SLIMEC" check "../jan-ecosystem/$f" || exit 1
done
```

All 30 focused tests passed in 6.410 s, as did 34 previous enum/loop
checks, the Rust check, bootstrap controls, differential programs and
25 generated cases including three traps. Log SHA-256
`3512d2d461295f4e6e21471d2a74ef7e2a2b205d80eacf45f0ee740246ff3392`.
The seed build took 6.422 s and self-builds took 2.489 and 2.461 s.

| Stage 2 artifact | 6866e159 bytes | dce088d4 bytes | Stage 2 and 3 SHA-256 |
| --- | ---: | ---: | --- |
| C source | 1,216,557 | 1,281,466 | `f0a433402eb2b4508f064b1eb3e77fff69667e7c4a82eb9f054d205fede84b49` |
| Binary | 457,992 | 475,352 | `e5c28c52883deff57fd66e9d82e9992eafe5799b7be134b67683f4f9d481eb7e` |

The compiler grew by 17,360 bytes. This measurement is open for size
qualification. Standard-library checks improved from 54/57 to 57/57 and
package sources from 134/151 to 139/151. All 8 examples continued to
check and all 10 additional wire package sources checked. No prior
passing file regressed. These counts cover front-end checks only.

Twelve standalone source files still fail in dataframe, dispatch_live,
dsp_ring, game_sdk, media, scene_3d and tensor. Some use parent imports
which need an entry module. The dispatch_live package entry checks.
General mutable projections, disambiguation of repeated nested module
names, generic specialization, actual unrolling of reflection loops, full
corpus execution, other backend ports, cross-OS proof and retirement of
Rust remain open. This is partial progress on A01, A17 and A41.

## January 1 follow-up to b3c63e5d

Implementation through `5dc50d30` extends A01, A17 and A41 with mutable
places, concrete schema expansion and package checking. The independent
proofs and controls landed first in `12ab4458`, `76c38422`, `b5a674bc`,
`74867cbe`, `44deb326` and `5f3fadcc`.

The old interpreter returned the changed value from a mutable argument
but left the containing field or array unchanged. Its compound array
assignment stored 7 instead of 15. Native emission evaluated the index
twice. Both self-hosted execution paths trapped on concrete reflection.
The focused cases now check the Rust VM, self-hosted VM and self-hosted
C executable against explicit output including side effects. They cover
nested fields, indices, disjoint writes with a shared projected parent,
reflected reads and writes, declaration order, nested variant fields and
the descriptor escape diagnostic.

Struct field lookup and Copy checks share the same nominal resolver.
Field lookup substitutes generic and const arguments. Inferred Vec
elements, shader vector types and reduction result types are checked.
When a checked source uses super, the checker can recover its actual
declaring mod, lib or main entry. It verifies that entry loaded the
requested file before adopting its context. A stray source beside the
package cannot evade checking.

### Reproduction

Darwin 27.3.0 arm64, Homebrew clang 23.1.8, Python 3.15.3, Rust seed
`34fcce2f` in SLIME. The comparison uses a stage 2 compiler from
`b3c63e5d` in PREVIOUS and a sibling checkout of the combined source
tree at `56749910` in CORPUS. Both compilers see the same files.

```sh
"$SLIME" check compiler/src/main.slime
mkdir -p target/z03
export Z03_WORK=target/z03/final
SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh >target/z03/bootstrap.log 2>&1
shasum -a 256 target/z03/bootstrap.log
export Z03_SLIMEC="$PWD/target/z03/final/s2/slimec"
python3 -B -m unittest compiler/tests/copy_bounds.py compiler/tests/module_calls.py compiler/tests/checked_access.py compiler/tests/reflection_checks.py compiler/tests/mutable_places.py compiler/tests/library_types.py
bash compiler/tests/w4a2_enums_for_checks.sh
export CORPUS=../integrator
git -C "$CORPUS" rev-parse HEAD
python3 - <<'PY'
import os, subprocess
from pathlib import Path
for exe in (os.environ["PREVIOUS"], os.environ["Z03_SLIMEC"]):
    for pat in ("std/*.slime", "packages/*/src/*.slime", "examples/*.slime"):
        files = sorted(Path(os.environ["CORPUS"]).glob(pat))
        errors = [p for p in files if subprocess.run([exe, "check", p], capture_output=True).returncode]
        print(pat, len(files) - len(errors), len(files), errors)
PY
```

The Rust check, 47 focused tests (8.721 s), 34 enum/loop checks and
three-stage bootstrap passed. All 25 generated programs matched,
including 3 traps. The 12 compiler modules self-checked. Bootstrap log
SHA-256 `0f1a2e1fe0b0cf3f659a54a5945784b4f740d3cccccd2a34bff32fecd4041fee1`.

| Stage 2 artifact | b3c63e5d bytes | 5dc50d30 bytes | Stage 2 and 3 SHA-256 |
| --- | ---: | ---: | --- |
| C source | 1,281,466 | 1,360,869 | `946bafcfb01288f35ac4a0c321bdd27a3b240d09b781f51a7d94eda502567cb9` |
| Binary | 475,352 | 492,456 | `955fdbe7db391d65d23f476bb640c9eb55f2b814ad4a9903e96f193b476ca227` |

The seed build took 6.878 s. Self-builds took 3.156 and 3.235 s. The
17,104 byte binary increase and time changes remain open for performance
qualification.

The combined tree improved from 157/172 to 172/172 package source paths,
including the wire and structure additions and vp8, h264 and wav. All
57 standard library paths and 8 examples passed on both. These are
front-end checks. Multiple paths can exercise a shared module tree.

The reflection implementation covers concrete local declarations.
Generic function specialization, imported schema expansion, attribute
and layout metadata, full parallel reduction execution, mutable slice
aliases, full corpus execution, matching each Rust stage and all backend
and cross-platform proofs remain open. No Z03 completion claim.

### January 1 returned projection case

Proofs `1312b7f4` and `33986f1c` exposed rejection of disjoint indexed
places and the missing main result in both self-hosted execution paths.
Fixes `2481545e` and `c704a5ed` compare the full path, normalize literal
indices across radices, reload shared parents on writeback and honor
the root main return type. The original reviewer case now prints 49
on all three engines. Equal indices, potentially equal dynamic indices,
repeated fields and parent-child overlaps stay rejected.

Same machine, tools and seed. PREVIOUS names the `d3c4f05f` compiler.

```sh
"$SLIME" check compiler/src/main.slime
mkdir -p target/z03/checked/s2 target/z03/checked/s3
"$PREVIOUS" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/z03/main_result
export Z03_SLIMEC="$PWD/target/z03/main_result"
python3 -B -m unittest compiler/tests/copy_bounds.py compiler/tests/mutable_places.py compiler/tests/checked_access.py
time "$Z03_SLIMEC" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/z03/checked/s2/slimec
time target/z03/checked/s2/slimec build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/z03/checked/s3/slimec
cmp target/z03/checked/s2/slimec.c target/z03/checked/s3/slimec.c
cmp target/z03/checked/s2/slimec target/z03/checked/s3/slimec
shasum -a 256 target/z03/checked/s2/slimec target/z03/checked/s2/slimec.c
```

All 38 focused tests passed in 8.070 s. Consecutive same-name builds
took 2.419 and 2.540 s and matched exactly. Different output basenames
gave identical C but differing Mach-O files. The 509,080 byte binary
SHA-256 was `9d7378b4e3a04e0e6365919c876a4b34103d12677a6d5bf8c416d34a81c6480b`
and 1,366,164 byte source SHA-256 was
`03b12123acfdda8db3c438fe67dd7d6f4171850f82103a6ef12203bcccf4c5eb`.
The size increase, non-scalar entry results and prior open work remain.

## January 1 generic free-function execution

The implementation through `da76ff8a` follows proof commits `6ded33fb`,
`fe8b5691`, `6e5499a5` and `f1ba3641` plus the nested container and Copy
controls. Free functions now receive a separate instance for each set of
concrete arguments. MIR and C use the same call dispatch, including
generic calls from another generic body, explicit module qualification,
imported functions, const array dimensions and local reflected shapes.
The generator declares vector types before referring to them through
nested containers. Normal recursion reuses an instance. Parameter flow
detects cycles that would expand a type at every recursive call.

Before the change, compiled generic calls emitted undeclared C types
for T and U. The VM trapped on reflection of a generic receiver, const
N printed as its own name and unqualified calls could pick a private
function in an unrelated module. The latter also caused failures when
the new audio codec added a private function named clamp. The tests
compare explicit values with the Rust VM, self-hosted VM and generated C
where supported. The growing-type test uses only the self-hosted checker.
The Rust seed overflowed its stack on that input, a separate open defect.

### Reproduction

Same Darwin 27.3.0 arm64 machine, clang 23.1.8, Python 3.15.3 and
`34fcce2f` seed. PREVIOUS points to the prior compiler at `45ae8235`.
CORPUS is the combined checkout at `9f221ad4`.

```sh
"$SLIME" check compiler/src/main.slime
mkdir -p target/z03
export Z03_WORK=target/z03/final
SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh >target/z03/bootstrap.log 2>&1
shasum -a 256 target/z03/bootstrap.log
export Z03_SLIMEC="$PWD/target/z03/final/s2/slimec"
python3 -B -m unittest compiler/tests/copy_bounds.py compiler/tests/module_calls.py compiler/tests/checked_access.py compiler/tests/reflection_checks.py compiler/tests/mutable_places.py compiler/tests/library_types.py compiler/tests/generic_calls.py
bash compiler/tests/w4a2_enums_for_checks.sh
export CORPUS=../integrator
git -C "$CORPUS" rev-parse HEAD
python3 - <<'PY'
import os, subprocess
from pathlib import Path
for exe in (os.environ["PREVIOUS"], os.environ["Z03_SLIMEC"]):
    for pat in ("std/*.slime", "packages/*/src/*.slime", "examples/*.slime"):
        files = sorted(Path(os.environ["CORPUS"]).glob(pat))
        failed = [p for p in files if subprocess.run([exe, "check", p], capture_output=True).returncode]
        print(pat, len(files) - len(failed), len(files), failed)
PY
```

All 65 focused tests (11.529 s), 34 established checks, bootstrap
controls, differential cases and 25 generated programs including
3 traps passed. All 13 compiler modules self-checked. The log SHA-256 is
`17076912abeeba326350ffc7303dce969179450c43502cc685aa8f7bd8957e91`.

| Artifact | 45ae8235 bytes | da76ff8a bytes | Stage 2 and 3 SHA-256 |
| --- | ---: | ---: | --- |
| C | 1,366,164 | 1,427,445 | `bfd0cacdbe8eb2e014042860af433f62f26da07bc243a4ffd94cbaf0265a0a22` |
| Binary | 509,080 | 526,360 | `b18d9580dc715b4504b6f100d04a42babb438a9b908014560a4d014286d56bbe` |

The seed build took 6.091 s, followed by 2.773 and 2.709 s. The
17,280 byte increase remains open for size qualification. Package
source checks improved from 167/183 to 183/183 on the combined
tree including the imaging additions. Both compilers checked 57/57
standard library files and 8/8 examples.

Checking a package still differs from executing it. Full generic
nominal and method specialization, all trait and inference rules,
same-named record types across modules in the backends, imported
reflection, complete concurrency execution, all target ports and full
stage parity remain open. A01, A17 and A41 retain their requirements.

## Receiver calls and concrete record layouts

At `ed01af7c` the free-function control passed. The VM reported unsupported
methods, C emitted unresolved type names for record fields, and the checker
accepted a conflicting argument. Proofs `fbc89399`, `585a0a55` and `272243f9`
exercise those cases, static and mutable receivers, nested layouts, imported
helpers, inherited Copy bounds, early returns and growing record types.

Implementation `7584c5d3` preserves the impl target and binds its parameters
before the method parameters. Concrete record fields drive C layout and
dependency ordering. Both backends use the checked receiver and call site.
The borrow checker includes the receiver in the argument sequence. Returning
branches use their own last-use positions, while loop exits retain the enclosing
lifetime. Merge `896a6795` incorporates the independently reviewed math changes
and qualifies method instances with their defining module.

Local arm64 Mac, macOS 27.3.1, Clang 23.1.8, Python 3.15.3 and Slime 0.0.10
seed. Set SLIME to the absolute path of the seed binary. For the before run
set Z03_SLIMEC to the previous stage two and use the first proof commit.

```sh
python3 -B compiler/tests/generic_receivers.py -v
```

For the combined proof use a fresh relative bootstrap directory.

```sh
export Z03_WORK=target/z03/combined
export SLIMEC_CC="$(command -v clang)"
bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/$Z03_WORK/s2/slimec"
python3 -B -m unittest discover -s compiler/tests -p '*.py'
```

All 84 focused cases passed in 14.557 seconds. All 25 generated programs
matched, including three traps. Stages two and three produced identical C
(SHA-256 `a63fbef440fa6679c8e6f14d7e026abcc5535b1d02608ec134feb4777975ea86`)
and binaries (`80ca5f863bb0db5e072e35b126bca92eef993cf91dee337891ac83d5a1d34a03`).
The seed build took 7.728 seconds and the two self-builds took 3.095 and
2.938 seconds. The stage-two executable increased from 527,592 bytes with
the initial math changes to 544,488 bytes with both repairs. This is a local
self-hosting measurement. Guarded performance and binary sizes remain open.

From the combined checkout at `b872a4e7` with the same Z03_SLIMEC, checks
passed for 57/57 std paths, 185/185 package paths and 8/8 examples.

```sh
python3 -B - <<'PY'
import glob, os, subprocess
for pattern in ('std/*.slime', 'packages/*/src/*.slime', 'examples/*.slime'):
    files = sorted(glob.glob(pattern))
    bad = [f for f in files if subprocess.run([os.environ['Z03_SLIMEC'], 'check', f],
                                              capture_output=True, timeout=8).returncode]
    print(len(files) - len(bad), len(files), pattern, bad)
PY
```

These counts cover checking only. Full package execution, generic payload
enum layouts, disambiguating same-named generic C record tags from different
modules, exact diagnostic code parity, other hosts and the full stage oracle
remain open. Rust currently reports a return mismatch when an impl renames
the record's parameter. This is tracked separately from receiver execution.

### Generic enums, scoped literals and package execution

On Darwin 27.3 arm64 with the Slime 0.0.10 Rust seed, Clang 23.1.8
and Python 3.15.3, the plain generic record control in `9df6e76e`
already passed with the stage-two compiler from `7640dd56`. Generic
variant payloads produced undeclared C types. Same-named records
collided in C and the interpreter read the wrong module's layout.
The unchanged fixed-point package hit a zero divisor in the interpreter
and overflowed on a valid negative minimum in C. The DSP program indexed
an empty array in the interpreter and emitted an unknown array bound in C.

Further controls in `a3f01c05`, `65874f87`, `a3087202`, `b579c577`
and `4610245f` cover the smallest i64 literal, a generated name matching
a user identifier, duplicate enum names, a conflicting shorthand payload
and local values returned from branches. With the same constant name in
two modules the interpreter printed LEVEL instead of -31, and C printed
-31 instead of 12 for the second module. The vector branch test reduced
a bootstrap failure to a branch-local tail expression.

The repairs through `74c8d2e2` use concrete payload types, distinguish
module declarations, and bind scalar constants in the checker before
lowering. The C backend escapes identifier separators and uses checked
subtraction before narrowing a negative magnitude. The interpreter keeps
that magnitude unsigned until applying its sign. Both backends use the
expected result to infer missing generic dimensions. The C backend reads
the checked type of a local even before the branch has been emitted.

Use an absolute path to the Rust seed in SLIME and fresh work directories.
For the before comparison set Z03_SLIMEC to the previous stage-two compiler.

```sh
python3 -B compiler/tests/nominal_execution.py -v
"$SLIME" check compiler/src/main.slime
export Z03_WORK=target/z03/nominal
export SLIMEC_CC="$(command -v clang)"
bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/$Z03_WORK/s2/slimec"
python3 -B -m unittest discover -s compiler/tests -p '*.py'
```

All 98 focused tests passed in 17.821 seconds, including 14 nominal and
execution cases. The seed and both self-hosted paths produced 7, 12,
2147483647 and -2147483648 for the fixed-point calculations, and 2950
for the DSP kernel. The bootstrap matched 25/25 generated programs with
three traps. All 13 compiler modules checked. Stages two and three matched
byte-for-byte for C (SHA-256 `435624040c21211d2bca3af85de5ae55ed2e503b88fe0bd7b03bbb414474059a`)
and the binary (`df0ab1869741048a720a19284f9e441686ee4ffe352c0044f96ed41a42f3c208`).
The three builds took 7.248, 3.289 and 3.003 seconds. Relative to
`7640dd56` the local stage-two binary grew from 544,488 to 562,744 bytes
and C from 1,501,671 to 1,562,259 bytes. Size and performance qualification
are open.

The source check command above for aggregate paths, run at `75005f1e`
with this new stage two, passed for 57/57 standard library files, 196/196
package files and 8/8 examples. Those counts cover checking. Remaining
work includes broader package execution, named struct-like variant
payloads, nonliteral constant evaluation, alias and diagnostic parity,
the complete stage oracle and platform coverage.

#### Returned review, imported array dimensions

The reviewer showed two legal arrays failing C generation when their
length came from an imported constant. The controls in `6081a1b6`
also cover a local constant, an imported hexadecimal width in a function
signature and an identically named const generic. Before the repair the
literal and generic controls passed while the imported C case failed.
At `5d46accf`, declared dimensions use module lookup, keeping shadowing
generics symbolic. Repeats take the checked length, including the resolved
value of a local or imported integer literal. Nonliteral const evaluation
remains open.

On the same machine and tools, all 3 dimension cases, all 14 nominal
cases and the independent reviewer challenge at `1d847acb` passed. The
challenge returned 101 for explicit and inferred arrays on all three
paths and rejected the foreign variant. Seed and self-builds took 8.225,
3.373 and 3.478 seconds. Both stages matched for C (1,570,243 bytes) and
binary (562,728 bytes). The review file resides in a separate checkout.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/repair/$d; done
root=target/z03/repair
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/constant_widths.py
python3 -B compiler/tests/nominal_execution.py
python3 -B ../jan-z03f-read/compiler/tests/review_series_nominal.py "$SLIME" "$Z03_SLIMEC"
```

### Named payloads and borrowing an array at a call

At `f081e0a3`, positional variants and the original decimal money package
passed. The interpreter printed the names of unbound fields for a named
variant. C emitted an undeclared type for the same constructor and could
not pass a fixed-size byte array to the CSV scanner. At `aa9d08d6` a generic
record match printed two zeros in C instead of 19 and -1. The malformed
payload control `1b0c6070` also showed an integer accepted for a boolean
field. The expected values come from source-level calculations alongside
the Rust seed.

At `65c11365` the checker and C emitter share the same concrete variant
description. Pattern tests and bindings project by declared name. MIR
retains the owner and field names for the interpreter. Array arguments
borrow their storage using the same checked slice representation as
indexing. These tests load package code unchanged, then append small
callers. The CSV test includes the actual crc_hash module.

Darwin 27.3 arm64, Slime 0.0.10 Rust seed, Clang 23.1.8, Python 3.15.3.
Use an absolute seed path in SLIME and a fresh working directory.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/repair/$d; done
root=target/z03/repair
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/package_execution.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/checked_access.py
```

The 10 package and pattern tests, 14 nominal tests and 11 checked access
tests passed in 1.873, 2.592 and 6.585 seconds. The quoted CSV row has
three fields, half-even rounding gives 2, 4 and -2, the envelope gives
50, 100, 75 and 50 percent before sustain, and the contrast ratios round
to 21 and 1. The two sibling receivers returned 12 and 18. The negative
cases reject duplicate, unknown, missing and incorrectly typed fields.
Stages two and three matched byte-for-byte. Build times were 7.922, 3.822
and 3.531 seconds. Compared with `169aff20` the self-built binary grew
from 562,728 to 579,416 bytes and C from 1,570,243 to 1,585,262 bytes.

Using the aggregate source check loop above at `e1e7d199` passed 57/57
standard library paths, 199/199 package files and 8/8 examples. This is
a check-only measurement beyond the specific executed cases. Full package
execution, complete stage equivalence, other hosts and performance and
size qualification remain open.

### Invalid declarations and literal widths

The first 28 independent cases at `74f5f315` had 25 differences from the
Rust compiler. Unknown variants, mismatched fields, cross-enum patterns
and out-of-range integer literals passed through checking, or reported
different codes. Valid positional and named constructors served as
controls. Cases in `f9ad9e7c` and `ce9c72ec` cover nested public fields,
radix and signed boundaries and contextually typed constructor arguments.

At `0c3cc99c` both checkers agree on the exit status and complete set
of diagnostic codes in 42 cases, including a 65-bit magnitude and the
valid minimum signed i64. A separate two-module case reads a public field
through a type named only in its declaring module. The checker now uses
the declared payload types for unsuffixed numbers, handles an immediate
unary sign before testing representability and checks ownership of patterns
against their enum. Source checks exposed three previously imprecise cases.
Fs.open returns a file in its success branch, vector normalization preserves
the vector type, and descriptor projections resolve during unrolling.

Darwin 27.3 arm64, Slime 0.0.10 Rust seed, Clang 23.1.8, Python 3.15.3.
Use an absolute SLIME path and fresh output directories.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/repair/$d; done
root=target/z03/repair
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/package_execution.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/declaration_failures.py
python3 -B compiler/tests/reflection_checks.py
python3 -B compiler/tests/generic_receivers.py
python3 -B compiler/tests/generic_calls.py
```

The 57 focused test methods passed, including the two diagnostic methods
in 0.491 seconds. Stage times were 6.947, 3.301 and 3.078 seconds. Stages
two and three produced identical C and binaries. Compared with `04a28da6`
the binary changed from 579,416 to 579,624 bytes and C from 1,585,262 to
1,605,775 bytes. The aggregate source check loop above at `423ec131`
passed 57/57 standard library, 199/199 package and 8/8 example paths.

These tests compare code sets. Exact source spans, all diagnostic text,
128-bit integer bounds, nonliteral constants, wider execution parity,
other hosts and guarded performance and size targets remain open.

#### Returned review, numeric match patterns

The review at `d9a0d479` showed that the checker rejected 256u8 in the
constructor but allowed it in a pattern. Further tests at `36ada74f`
found that hexadecimal bounds lost their radix, negative patterns matched
positive values in the interpreter, and both execution paths treated a
binary pattern as decimal. The repair at `3019f55c` carries the suffix
through parsing, checks the declared payload width and normalizes digits
without losing the sign. Patterns use the same range rules as expressions.

On the same host and tools the four independent reviewer cases, six
additional pattern bounds, one execution case and all 26 package, nominal
and declaration methods passed. The execution case printed 8, 17 and -1
across all three paths. The aggregate check loop at `d9f9ad3f` passed
57/57 standard library, 199/199 package and 8/8 example paths. The stage
builds took 7.152, 3.369 and 3.002 seconds. Both stages matched, with
1,611,654 bytes of C and a 579,720 byte binary.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/pattern/$d; done
root=target/z03/pattern
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/package_execution.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/declaration_failures.py
python3 -B compiler/tests/pattern_numbers.py
git show d9a0d479:compiler/tests/review_enum_bounds.py >target/z03/review_enum_bounds.py
python3 -B target/z03/review_enum_bounds.py "$SLIME" "$Z03_SLIMEC" >target/z03/reviewer.log
```

#### Checked integer constants and array dimensions

On Darwin 27.3 arm64 with the Slime 0.0.10 Rust seed, Rust 1.100.1,
Clang 23.1.8 and Python 3.15.3, the literal control in `17dc3412`
passed. The interpreter printed the identifiers TOTAL and FINAL and C
printed zeroes where the seed printed -22 and -3. All 16 initial invalid
programs slipped through. `a44d2095` and `fac12efb` added independent
failures for qualified and forward block constants, scope and width.

`da4d4293` evaluates integer expressions before forming signatures and
layouts. Both backends consume the same typed scalar at each use.
Signed minimum values, unsigned high bits, checked intermediate values,
shifts, cycles, zero divisors and lexical shadowing are covered. Run from
the repository root with SLIME pointing to the absolute Rust seed path.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/repair/$d; done
root=target/z03/repair
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/constant_expressions.py
python3 -B compiler/tests/constant_widths.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/declaration_failures.py
python3 -B compiler/tests/pattern_numbers.py
python3 -B compiler/tests/generic_calls.py
```

All 43 methods passed, including 20 malformed constant or dimension
cases in the rejection method. The three builds took 7.154, 3.623 and
3.114 seconds. Stage two and three C and executables were byte-identical.
Compared with `4a225db7`, the stage two executable grew from 579,720 to
596,856 bytes and C grew from 1,611,654 to 1,656,725 bytes. Track the
17,136-byte compiler increase during final qualification. These are
development compiler measurements. Guarded binary and speed acceptance
remain open. The aggregate source check loop above at `534b691e` passed
57/57 standard library, 213/213 package and 8/8 example paths.

The evaluator covers integer types through 64 bits on this host.
Noninteger expression folding, 128-bit and other target widths, compound
symbolic dimensions with unspecialized generics, exhaustive corpus parity
and cross-host qualification remain open.

#### Early return and error conversion

The explicit match in `23adcb18` passed. The original interpreter and C
both skipped the callee under `?`, printing 1 twice instead of 9 and
none for a generic chain. Five invalid uses passed checking. Further
cases at `5543a217`, `34f2df7c` and `412a6b72` cover short circuiting,
direct constructors, ordered argument effects and exact dispatch for two
source error types. In C a failed argument originally skipped two earlier
calls whose effects were still pending.

`12328cb9` lowers propagation to a success branch and an early return.
It builds the enclosing function's return type even when the success
payload changes. A single matching concrete From implementation runs
only on the error path. An ordinary inherent method is insufficient.
The new checker cases require E0313 on all six invalid programs.

On the same Darwin arm64 host and tools as the integer proof, from the
repository root with SLIME set to the absolute Rust seed path.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/propagation/$d; done
root=target/z03/propagation
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/early_returns.py
python3 -B compiler/tests/mutable_places.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/declaration_failures.py
python3 -B compiler/tests/generic_receivers.py
python3 -B compiler/tests/generic_calls.py
```

60 focused methods passed. The three builds took 7.777, 4.474 and 3.409
seconds. Stages two and three matched byte for byte. The stage two
executable grew from 596,856 to 613,512 bytes and C from 1,656,725 to
1,787,052 bytes. Track the 16,656-byte compiler increase for final
qualification. The aggregate source check loop at `a16f6620` passed 57/57
standard library, 214/214 package and 8/8 example paths.

Open work includes generic From implementations, full alias resolution,
running test blocks through the stage compiler, scoped cleanup, trap
propagation, cross-target checks and guarded size and speed qualification.

#### Scoped cleanup on exits and traps

`bab25a00` established the explicit-call control, five rejected transfers,
and 17 baseline failures. Both backends silently skipped deferred bodies.
`5d1e5fcb` covers labelled loops, moved captures and mutation before a
trap. The first interpreter repair printed the old argument 3 instead
of 42 because the callee failed before its mutable arguments were copied
back. The Rust seed suppresses buffered output on a trap. The two trap
tests use independent LIFO and mutation expectations in both stages.

`e79b02dc` gives guards lexical captures. The interpreter enters separate
MIR blocks on the existing frame. C callbacks borrow stack locals under
a thread-local registration chain. Both pop a handler before invoking it,
freeze the computed return value, and run older handlers in reverse order.
These cases cover normal, break, continue, return, propagation and trap
exits. Deferred reads remain live to scope exit and deferred takes reserve
their value on registration.

On the same Darwin arm64 host, seed and tools as the propagation proof,
run from the repository root with SLIME set to the absolute Rust seed.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/cleanup/$d; done
root=target/z03/cleanup
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/early_returns.py
python3 -B compiler/tests/mutable_places.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/declaration_failures.py
python3 -B compiler/tests/scoped_cleanup.py
python3 -B compiler/tests/copy_bounds.py
```

All 64 focused methods passed, including seven invalid cleanup cases.
Builds took 12.081, 4.625 and 4.092 seconds. Stages two and three produced
identical C and binaries. The stage two executable grew from 613,512 to
647,432 bytes and C from 1,787,052 to 1,832,432 bytes. Record that
33,920-byte compiler increase for qualification. The aggregate source
check loop at `092ca728` passed 57/57 standard library, 224/224 package
and 8/8 example paths.

Open work includes task cancellation, full path-sensitive capture and
projection ownership, guards inside unspecialized generic code, test
execution, all-target equivalence and guarded size and speed targets.

#### Option and Result methods

`5aa5fc33` established an explicit-match control. The original VM reported
an unsupported unwrap_or, while C emitted zero instead of the payload.
`9b811e9f` and `8c337100` added conversions, direct constructors and
consumption of move-only data. `4dbc7242` snapshots the receiver, then
evaluates the eager fallback exactly once before selecting the payload.
Both engines run cleanup when unwrap or expect fails. Predicates borrow,
while conversions consume move-only inputs.

The independent branch-selection program returned 34, 2 and 26 as expected
on the seed, VM and generated C. The seed rejected a separate non-Copy
String fallback with E_COPY_NON_COPY at the selection temporary. Its
stage-only test uses independent outputs ready and other. Repair of the
Rust seed is tracked separately.

On the same Darwin arm64 host, seed and tools as the scope proof, run
from the repository root with SLIME set to the absolute Rust seed.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/payload/$d; done
root=target/z03/payload
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/early_returns.py
python3 -B compiler/tests/mutable_places.py
python3 -B compiler/tests/package_execution.py
python3 -B compiler/tests/declaration_failures.py
python3 -B compiler/tests/scoped_cleanup.py
python3 -B compiler/tests/wrapped_values.py
```

54 focused methods passed including six invalid calls and four ownership
errors. The builds took 8.925, 4.365 and 3.561 seconds. Stages two and
three had identical C and binaries. The executable grew from 647,432 to
664,296 bytes and C from 1,832,432 to 1,860,454 bytes. Track the
16,864-byte compiler increase in final qualification. The aggregate
source check at `53441cd2` passed 57/57 standard library, 225/225 package
and 8/8 example paths.

Higher-order combinators, precise projected moves, exact trap wording,
all-target equivalence and guarded size and performance remain open.

#### Running test declarations on the stage VM

At `f53f21c3` the ordinary main control passed, while all five suite
scenarios stopped with unknown command. `b91e4269` added package and text
mode cases. `13e889dc` introduces test-only MIR lowering and an isolated
frame for each test item, including duplicate names. A failed assertion
or failed propagation unwinds cleanup and leaves later tests runnable.

The runner accepts repeated substring filters, JSON and text reports,
integer and boolean property inputs, seed and case count. For seed 17
both compilers generated I32(-1268323936) and Bool(false) and reduced
the first failing input to I32(0) and Bool(false). Tests compare the
individual names, pass/fail and case counts of nine actual tests across
varint_wire, hex_base64 and semver_ver with eight cases per property.

On the same Darwin arm64 host and tools as the wrapped value proof, run
from the repository root with SLIME set to the absolute Rust seed.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/runner/$d; done
root=target/z03/runner
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/early_returns.py
python3 -B compiler/tests/scoped_cleanup.py
python3 -B compiler/tests/wrapped_values.py
python3 -B compiler/tests/stage_testing.py
```

42 focused methods passed. Builds took 8.668, 3.963 and 3.468 seconds.
The stage two and three C and binaries matched byte for byte. The stage
two executable grew from 664,296 to 680,904 bytes and generated C grew
from 1,860,454 to 1,893,608 bytes. Track the 16,608-byte increase for
final qualification. The aggregate check at `af039691` passed 57/57
standard library, 226/226 package and 8/8 example sources.

Open work includes coverage-guided scheduling beyond the initial seeded
cases, structured and floating inputs, replay recording, full shrinking,
test attributes, non-VM backends and exact error locations. Unsupported
property inputs fail explicitly. A broader execution probe also found
missing checked_div, wrapping arithmetic, clamp, floor and higher-order
calls. Guarded performance and cross-host size targets remain open.

## Numeric methods and scalar bounds

Before 0eccf3a5 the control in 0b57fc5f passed and 12 subcases
failed. The VM rejected arithmetic calls, generated C returned zero,
and six invalid calls passed type checking. The physics2d check then
caught lost precision in nested min and clamp. Probe 5d50ad79 reproduced
this and b45c1c3a fixed it. macOS 27.3.1 arm64, Rust 1.100.1, Slime
0.0.10 seed, Clang 23.1.8 and Python 3.15.3.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/methods/$d; done
root=target/z03/methods
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/early_returns.py
python3 -B compiler/tests/math_calls.py
python3 -B compiler/tests/numeric_methods.py
python3 -B compiler/tests/stage_testing.py
for f in examples/01_hello_math.slime std/color.slime std/csv.slime packages/{color_oklab,crc_hash}/src/lib.slime; do echo "$f"; "$Z03_SLIMEC" test "$f" --json --fuzz-cases 5 | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d["passed"],d["failed"],[x["error"] for x in d["tests"] if not x["passed"]][:5])'; done
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
```

32 focused methods passed including 120 integer comparisons with
independently computed answers across the seed, VM and generated C.
The three builds took 10.591, 4.402 and 4.469 seconds. The two self-built
executables and their C matched byte for byte. Stage two grew from 680,904
to 681,096 bytes and C grew from 1,893,608 to 1,928,106 bytes. Example math
passed 3/3, CSV 6/6, color_oklab 2/2 and crc_hash 3/3. Standard color
passed 1/2 with a remaining unsupported vec4 call.

At aggregate b655873e, 243/243 package, 8/8 example and 56/57 standard
sources checked. The new std/math.slime uses u128 conversion and arithmetic
still missing from the self-hosted compiler. Vector math, full intrinsic and
diagnostic parity, performance and platform qualification remain open.

## Unsigned 128-bit arithmetic and floating bit patterns

Proof b58af0cb passed its u64 control and reproduced five failing subcases
including acceptance of 2^128, interpreter cast overflow and incorrect
floating bit conversions in generated C. Implementation 6947757e handles
full-width arithmetic, literals and conversions. Proof bf17c603 then caught
missing explicit overflow policies in both stages. Fix a74ed668 handles the
policies and validates conversions. macOS 27.3.1 arm64, Rust 1.100.1, Slime
0.0.10 seed, Clang 23.1.8 and Python 3.15.3. The sibling aggregate worktree
for these commands was at 6ea5b455.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
root=target/z03/wide
mkdir -p "$root/seed" "$root/s2" "$root/s3"
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec" >"$root/second.log" 2>&1
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/wide_unsigned.py -v >target/z03/after 2>&1
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
root=target/z03/wide
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/numeric_methods.py
python3 -B compiler/tests/math_calls.py
python3 -B compiler/tests/stage_testing.py
root=target/z03/wide
export Z03_SLIMEC="$PWD/$root/s2/slimec"
"$Z03_SLIMEC" test ../integrator/std/math.slime --filter "binary64" --json
sed -n '/^\/\/ Nonzero finite binary64/,$p' ../integrator/std/math.slime > "$root/main.slime"
cat >>"$root/main.slime" <<'SRC'
pub fn main() {
    println(fused_mul_add_f64(1.25f64, 6.0f64, 0.5f64) == 8.0f64)
    let t = 0.000000007450580596923828125f64
    println(fused_mul_add_f64(1.0f64 + t, 1.0f64 - t, -1.0f64).to_bits() == 0xbc90000000000000u64)
    println(cbrt_f64(2.0f64).to_bits() == 0x3ff428a2f98d728bu64)
    println(cbrt_f64(f64.from_bits(1u64)).to_bits() == 0x2990000000000000u64)
}
SRC
"$SLIME" run "$root/main.slime"
"$Z03_SLIMEC" run "$root/main.slime"
"$Z03_SLIMEC" build "$root/main.slime" --rt compiler/rt/slime_selfhost_rt.c -o "$root/sample" && "$root/sample"
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
```

All 28 focused methods passed. Both standard binary64 tests passed in the
stage two VM. The four independent comparisons above returned true in all
three paths, including the generated C executable. The aggregate checked
57/57 standard files, 243/243 package files and 8/8 examples. Stage two and
three C and executables matched byte for byte. Builds took 9.441, 4.197
and 3.648 seconds. Executable size increased from 681,096 to 697,720
bytes and C from 1,928,106 to 1,954,558 bytes. Track the 16,624-byte
increase for qualification. Generated C uses the Clang/GCC unsigned
128-bit extension. Targets without it, signed 128-bit execution, the
full intrinsic set, non-scalar math, performance and other hosts remain
open. Checking a source is separate from executing all of its tests.

## Float vectors and column-major matrices

178ccbdd passed a scalar control and reproduced ten failed subcases across
construction, malformed input, swizzle reads, component mutation and geometry.
0ce25d05 added the checker, VM and generated C support. Noncommuting
column transforms at 6e059bcd then reproduced six more failures. 781fb7da
implements mat2, mat3 and mat4 identity, construction, composition and
vector transforms. macOS 27.3.1 arm64, Rust 1.100.1, Slime 0.0.10 seed,
Clang 23.1.8 and Python 3.15.3. The sibling aggregate was a629dcc1.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/vectors/$d; done
root=target/z03/vectors
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/wide_unsigned.py
python3 -B compiler/tests/math_calls.py
python3 -B compiler/tests/numeric_methods.py
python3 -B compiler/tests/vector_math.py
for lib in math color; do "$Z03_SLIMEC" test ../integrator/std/$lib.slime --json; done
cat ../integrator/std/math.slime >target/z03/transform.slime
cat >>target/z03/transform.slime <<'SRC'
pub fn main() {
    let m = mat4_translate_scale(3.0, 5.0, -1.0, 2.0, 4.0, 8.0)
    println(m * vec4(2.0, 1.0, 3.0, 1.0) == vec4(7.0, 9.0, 23.0, 1.0))
    println(circle_overlaps(vec2(1.0, 2.0), 1.0, vec2(4.0, 6.0), 4.0))
    println(cbrt_f64(2.0f64).to_bits() == 0x3ff428a2f98d728bu64)
}
SRC
"$SLIME" run target/z03/transform.slime
"$Z03_SLIMEC" run target/z03/transform.slime
"$Z03_SLIMEC" build target/z03/transform.slime --rt compiler/rt/slime_selfhost_rt.c -o target/z03/transform && target/z03/transform
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
```

26 focused methods passed. Builds took 10.735, 4.213 and 3.993 seconds.
The last two C files and executables were byte-identical. Stage two grew
from 697,720 to 714,952 bytes, generated C from 1,954,558 to 2,018,294
bytes. Track the 17,232-byte binary increase for final qualification.
Aggregate source checks passed 57/57 standard, 256/256 package and 8/8
example files. Stage two executed all five standard math and both standard
color tests successfully. All three execution paths returned three true
results for the complete standard math file with the transform probe.

Open work includes integer vectors, broader vector intrinsics, table
storage for the physics example, callable values, full corpus and stage
parity, guarded performance and cross-platform checks.

## Named function values

d37f877f passed its direct control and exposed nine failing cases. These
included a callback parameter shadowing a local function. The VM called
the wrong function and returned six instead of ten. e24ec5e4 types
function values, carries their defining modules and dispatches indirect
calls. 0f4dd713 adds returned callbacks and generic specialization.
macOS 27.3.1 arm64, Rust 1.100.1, Slime 0.0.10 seed, Clang 23.1.8 and
Python 3.15.3.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/named/$d; done
root=target/z03/named
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/callables.py
python3 -B compiler/tests/generic_calls.py
python3 -B compiler/tests/stage_testing.py
python3 -B compiler/tests/vector_math.py
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
```

34 focused methods passed. The builds took 9.350, 4.272 and 3.791
seconds. Stage two and three C and executables matched byte for byte.
Stage two grew from 714,952 to 731,512 bytes and generated C grew from
2,018,294 to 2,037,464 bytes. Track this increase during qualification.
A preliminary rebuild using the previous stage checked 57/57 standard,
256/256 package and 8/8 example sources at 1506a7b2. Anonymous closures,
captures, mutable callback parameters, broader execution, exact stage
agreement and speed and size qualification remain open.

### January anonymous callbacks and lexical capture lifetimes

Proof commits b30e2bbf, 8402d024, 850da5fd and 5089669f exercise
anonymous functions and the lifetime of their environments. The named
callback control passed before 26da33ae introduced typed closure lifting,
VM environments and C adapters. The initial implementation returned
10/11/33/33 in the VM and 12/13/39/39 in C for the snapshot example.
a947167c distinguishes immutable snapshots from mutable captures and
checks conflicts up to the last alias use. ca6238ba tracks forwarded
captures and rejects escaping callbacks even when a later declaration
contains the return. Both engines now agree with the seed on 10/13/39/39.

Machine and tools were macOS 27.3.1 arm64, Rust 1.100.1, Slime 0.0.10
seed, Clang 23.1.8 and Python 3.15.3. SLIME names the absolute seed path.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/closure/$d; done
root=target/z03/closure
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/callables.py
python3 -B compiler/tests/generic_calls.py
python3 -B compiler/tests/stage_testing.py
python3 -B compiler/tests/anonymous.py
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
```

The three builds took 10.235, 4.319 and 3.890 seconds. Stages two and
three matched byte for byte in generated C and executable form. Stage
two grew from 731,512 to 748,712 bytes and its C source from 2,037,464
to 2,119,179 bytes. Keep the size increase open for qualification.
All 40 focused methods passed, including 12 anonymous callback cases.
Stage two checked 57/57 standard library sources, 270/270 package
sources and 8/8 examples at ff479162. This count measures checking
only. Full execution of the standard library tests, broader callback
parity including indirect and generic use, exact diagnostic agreement,
and performance and size qualification remain open.

### January standard library execution and runtime support

The 71d2e30e stage passed 73 of 131 existing standard library tests. It
also stopped the TAR test process when a mutable range was interpreted
as an ordinary struct with no field names. Proofs 5d066b02, c6274b85,
33aaad13, 668d68c4, aaace98d and 602f86ac include explicit byte and
Unicode answers, nested enum inequality, vector projections, mutable
slices, range iteration, assertion positions and alternative patterns.
The original generated byte conversions returned eight zeros. The VM
did not support wrap_u8 and read an outer variable inside conditional
patterns.

a0aaa06f and 17c0a569 add byte conversion, aggregate equality, text
operations and mutable projection writes. 3fa46f21 adds vector storage
operations, a checked allocation path and static receiver dispatch.
a430322a lowers ranges as range values and writes back only selected
rows. cd4be5ab locates failing assertions. 90435ac0 lowers pattern
alternatives and conditional payloads across engines. 480db756 adds the
affected existing suites. dd8246fe corrects the seed invocation for str
and vec. A direct seed run rejects duplicate inherent implementations
with E0316, and the original test blocks pass unchanged as clients of
the built-ins. The stage executes each whole source.

macOS 27.3.1 arm64, Rust 1.100.1, Slime 0.0.10 seed, Clang 23.1.8 and
Python 3.15.3. SLIME is the absolute path to the seed.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/library/$d; done
root=target/z03/library
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/std_runtime.py
python3 -B compiler/tests/nominal_execution.py
python3 -B compiler/tests/mutable_places.py
python3 -B compiler/tests/pattern_numbers.py
python3 -B compiler/tests/stage_testing.py
python3 -B compiler/tests/anonymous.py
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
python3 -B - <<'PY'
import glob,json,os,subprocess
passed=total=0
for path in sorted(glob.glob('std/*.slime')):
    p=subprocess.run([os.environ["Z03_SLIMEC"],"test",path,"--json","--no-record"],text=True,capture_output=True,timeout=20)
    report=json.loads(p.stdout)
    passed+=report["passed"]
    total+=report["executed"]
    if p.returncode:
        print(path,report["failed"],sorted({case["error"] for case in report["tests"] if case["error"]}))
print(passed,total)
PY
```

The 56 focused test methods passed. Builds took 12.101, 4.758 and
4.392 seconds. Stages two and three were byte-identical for generated
C and executables. Stage two grew from 748,712 to 798,776 bytes and
generated C from 2,119,179 to 2,209,063 bytes. Track these increases
against the original qualification limits.

At 1dd82234 stage two checked 57/57 standard sources, 281/281 package
sources and 8/8 examples. The VM executed all 131 standard tests,
passing 107. Failures remain in cli (1), collections (2), graph (1),
iter (1), map (1), physics2d (1), serde (1), set (1), simd (1),
smallvec (1), toml (1), ui (5), verify (6) and xml (1). The next
execution work includes associative collections, tables, parsing,
schema resolution and mutable operations. Broader C parity, diagnostic
agreement and performance and size qualification remain open.

### January ordered maps, sets and storage exchange

6cb1b2de specifies replacement order, stable and unordered deletion,
borrowed text keys, composite keys, growth and repeated compaction.
The previous stage passed the sequence control and rejected every
collection method. 0916503e uses a common power-of-two index for VM
maps and sets with separate dense payloads, cached hashes, a logical
order and inverse positions. f5d1201d covers projection writes and
argument mismatches. d090dbbd uses the key to update projected values
and checks the declared key and value types. 22829b4e requires stable
exchange addresses and the correct owned result. 61222266 implements
swap and replace on the VM and generated C paths.

Machine and tool versions were macOS 27.3.1 arm64, Rust 1.100.1,
Slime 0.0.10 seed, Clang 23.1.8 and Python 3.15.3. SLIME names the
absolute seed binary.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/ordered/$d; done
root=target/z03/ordered
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/associative.py
python3 -B compiler/tests/std_runtime.py
python3 -B compiler/tests/mutable_places.py
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
python3 -B - <<'PY'
import glob,json,os,subprocess
passed=total=0
for path in sorted(glob.glob('std/*.slime')):
    p=subprocess.run([os.environ["Z03_SLIMEC"],"test",path,"--json","--no-record"],text=True,capture_output=True,timeout=20)
    report=json.loads(p.stdout)
    passed+=report["passed"]
    total+=report["executed"]
    if p.returncode:
        print(path,report["failed"],sorted({case["error"] for case in report["tests"] if case["error"]}))
print(passed,total)
PY
```

All 30 focused test methods passed. The three builds took 12.535,
4.662 and 4.389 seconds. Stages two and three matched byte for byte
in both forms. The stage two executable grew from 798,776 to 815,720
bytes and generated C from 2,209,063 to 2,267,105 bytes. Size and
performance remain unqualified.

At 9723556f stage two checked 57/57 standard library files, 281/281
package files and 8/8 examples. VM execution rose from 107/131 to
119/131 standard tests. The twelve failures span cli, graph, iter,
physics2d, serde, simd and toml with one each, plus five UI tests.
The ordered collection changes cover VM execution. Native C collection
layouts, mutable key views, entry APIs, full diagnostics and wider
execution remain open.

### Borrowed UTF-8 and typed parsing

Independent controls `c9ceb7a5` and `80f50527`, implementation `9b9b73f4` and `4ac76098`. The prior stage passed the three-byte euro control but accepted a view into dead stack storage and mutation of borrowed bytes. Both execution paths lacked UTF-8 views and integer and boolean parsing. The second probe also found that rewrapping an extracted payload in Some could lose the loan.

On arm64 macOS 27.3.1 with rustc 1.100.1, Slime 0.0.10, Clang 23.1.8 and Python 3.15.3, use the release seed as SLIME, the debug seed with `1849b80b` as UTF8_SEED, and a separate aggregate checkout at `6bebec40`. Before implementing, run the text proof with SLIME set to the UTF-8 seed and Z03_SLIMEC set to the preceding stage (`003f6c86`).

```sh
python3 -B compiler/tests/text_views.py
```

The initial implementation ran the following bootstrap and aggregate checks.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/views/$d; done
root=target/z03/views
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
SLIME="$UTF8_SEED" python3 -B compiler/tests/text_views.py
python3 -B compiler/tests/std_runtime.py
python3 -B compiler/tests/mutable_places.py
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
python3 -B - <<'PY'
import glob,json,os,subprocess
passed=total=0
for path in sorted(glob.glob('std/*.slime')):
    p=subprocess.run([os.environ["Z03_SLIMEC"],"test",path,"--json","--no-record"],text=True,capture_output=True,timeout=20)
    report=json.loads(p.stdout)
    passed+=report["passed"]
    total+=report["executed"]
    if p.returncode:
        print(path,report["failed"],sorted({case["error"] for case in report["tests"] if case["error"]}))
print(passed,total)
PY
```

After the additional escape checks, repeat the focused bootstrap and standard tests.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/utf8/$d; done
root=target/z03/utf8
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
SLIME="$UTF8_SEED" python3 -B compiler/tests/text_views.py
git show 1849b80b:std/str.slime > "$root/str.slime"
"$Z03_SLIMEC" check "$root/str.slime"
# Switch to the same aggregate checkout with Z03_SLIMEC still absolute.
python3 -B - <<'PY'
import glob,json,os,subprocess
passed=total=0
for path in sorted(glob.glob('std/*.slime')):
    p=subprocess.run([os.environ["Z03_SLIMEC"],"test",path,"--json","--no-record"],text=True,capture_output=True,timeout=20)
    report=json.loads(p.stdout)
    passed+=report["passed"]
    total+=report["executed"]
    if p.returncode:
        print(path,report["failed"],sorted({case["error"] for case in report["tests"] if case["error"]}))
print(passed,total)
PY
```

All six text cases passed, including the three-engine values, invalid scalar boundaries and both negative loan probes. The earlier 12 standard runtime and 8 projected mutation cases passed. Stages two and three matched byte-for-byte in both outputs. Final seed, second and third builds took 14.55, 7.00 and 6.04 seconds on the shared machine. Stage two is 832,552 bytes (previous 815,720), C is 2,304,482 bytes (previous 2,267,105). The 2.06% executable increase over the previous intermediate stage needs qualification against the guarded baseline.

The compiler checked the new str library, and the aggregate check passed 57/57 standard modules, 281/281 package sources and 8/8 examples. VM execution advanced from 119 to 121 of 131 tests with cli and toml. Graph, iter, physics2d, serde, simd and ui still have failures. Native UTF-8 results point into the original storage. The interpreter materializes text in its internal value representation. This does not establish allocation accounting, general provenance through every aggregate or parity for all 128-bit conversions. Release qualification remains open.

#### Branch provenance correction

Review caught a local optional UTF-8 loan returned after an if binding. In `ed710715`, the positive control passed and all eight escape or mutation probes were incorrectly accepted on `64b8e6a1`. In `444fd47e`, the checker records the possible storage bindings while aliases are in scope and combines both branches or all match arms. All eight negative probes, the control and the six previous text cases passed on the same machine with the same seeds.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/joined/$d; done
root=target/z03/joined
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
SLIME="$UTF8_SEED" python3 -B compiler/tests/text_views.py
SLIME="$UTF8_SEED" python3 -B compiler/tests/text_joins.py
git show 1849b80b:std/str.slime > "$root/str.slime"
"$Z03_SLIMEC" check "$root/str.slime"
```

Build times were 12.35, 5.10 and 4.65 seconds. Both stage outputs matched exactly, with an 849,176-byte executable and 2,314,193-byte C file. The intermediate binary size increase is still open for qualification. This change addresses joined local text and payload aliases. Comprehensive aggregate lifetime checking is still open.

### Generational table execution

Independent tests `faa54dba`, `7988f7c1`, `42c92376` and `2e3aefb9`. Implementations `54858507`, `14741f0f`, `2e9b7861` and `4b4676fd`. Earlier stage `4e81d525` passed the literal row control but had no table constructor. An intermediate implementation discarded row mutations on continue and break, and failed to reject insertion during mutable iteration. The corrected VM uses a fresh arena per constructor across nested calls, a generational slot index and a dense reverse mapping. Mutable iteration commits the row through a scoped guard on all exits. Disjoint projected tables remain writable.

The same arm64 macOS 27.3.1 host used rustc 1.100.1, release Slime 0.0.10, Clang 23.1.8 and Python 3.15.3. Set SLIME to the seed and Z03_SLIMEC to the preceding stage for the initial red run.

```sh
python3 -B compiler/tests/tables.py
```

At `2e9b7861` run the following, switching to an aggregate checkout at `4202e2eb` for coverage.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/tables/$d; done
root=target/z03/tables
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/associative.py
python3 -B compiler/tests/tables.py
python3 -B compiler/tests/table_borrows.py
python3 -B compiler/tests/callables.py
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
python3 -B - <<'PY'
import glob,json,os,subprocess
passed=total=0
for path in sorted(glob.glob('std/*.slime')):
    p=subprocess.run([os.environ["Z03_SLIMEC"],"test",path,"--json","--no-record"],text=True,capture_output=True,timeout=20)
    report=json.loads(p.stdout)
    passed+=report["passed"]
    total+=report["executed"]
    if p.returncode:
        print(path,report["failed"],sorted({case["error"] for case in report["tests"] if case["error"]}))
print(passed,total)
PY
```

This passed 10 associative, 6 table, 1 disjoint iteration and 6 callable cases. The aggregate checked 57/57 standard modules, 290/291 package sources and 8/8 examples. VM execution rose from 121 to 124 of 131 tests with graph, physics and UI quad emission. Remaining failures are iter, serde, simd and four UI tests. The one check failure came from lens_core using a u32 capacity, which the seed accepts. After correcting this and adding an explicit capacity control, run the following from the implementation checkout.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/table_index/$d; done
root=target/z03/table_index
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/tables.py
python3 -B compiler/tests/table_borrows.py
# From the aggregate checkout at 779fee4e
"$Z03_SLIMEC" check packages/lens_core/src/lib.slime
```

The corrected seven table cases and projection test passed, and lens_core checked cleanly. Seed and stage builds took 16.37, 6.09 and 5.62 seconds. Stages two and three matched exactly. The executable was 882,728 bytes, C was 2,370,412 bytes, up from 849,176 and 2,314,193. Size and performance qualification remain open. These are VM execution results. The interpreter models logical capacity and copies internal values, so this does not prove physical zero allocation, a native SoA layout or C table emission. The Rust seed separately rejected reserve and retain_id_mut in lowering and lost a non-unit pair_mut result. These require separate seed repair.

#### Duplicate pair trap

The L03 contract requires AliasedPairMut when both live IDs refer to one row. At `bd76552b`, `7bb6dfeb` passed distinct and stale generations but the duplicate returned None. `57a2240e` traps after validating both handles. The three seed and VM cases passed, both bootstrap artifacts matched, binary size stayed 882,728 bytes and C grew by 14 bytes to 2,370,426. Stage timings on the same host were 16.23, 5.87 and 5.40 seconds.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/pair/$d; done
root=target/z03/pair
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/table_pair_alias.py
```

### Seed table parity for self-hosting

On macOS 27.3.1 arm64 with Rust 1.100.1, Slime 0.0.10, Clang 23.1.8, Python 3.15.3
and Node 26.15.1, proof c061abca passed its ordinary retain control. Reserve
and ID-aware retain failed with E0323 and the callback result in pair_mut was
typed as unit in MIR. Additional cases in b17dea91 exposed E_COPY_NON_COPY
when moving a String field out of a removed row.

Implementation 7ee1614a gives the callback the original live handle while
compacting, propagates its pair result, lowers reserve and clear and moves owned
fields out of temporaries. Eight external cases passed on VM, JIT, native and
Wasm, including slot reuse and stale IDs. The first seven took 8.914 s and the
reuse case 0.86 s. Five L03 table checks, the sibling-field ownership check and
strict library Clippy passed. The incremental debug build took 13.88 s and the
CLI was 166,528,976 bytes. These figures do not qualify release performance.
This does not cover all other table methods or the self-hosted C backend.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-lower/tests/table_callbacks.py -v
cargo test --locked --offline -p slime-cli --test l03_recursive_structures table_
cargo test --locked --offline -p slime-lower --test aggregate_drop moving_one_field_keeps_the_other_owned_until_exit
cargo clippy --locked --offline --no-deps --lib -p slime-mir -p slime-lower -p slime-vm -p slime-cranelift -p slime-llvm -- -D warnings
wc -c target/debug/slime
```

### Single-row callbacks, pair IDs and actual reservation

Proof 812c261d on macOS 27.3.1 arm64 (Rust 1.100.1, Slime 0.0.10,
Clang 23.1.8, Python 3.15.3, Node 26.15.1) passed the ordinary pair control
but capacity, scoped row mutation and indexed pair visits failed to check.
An argument-free insert reached the lowerer and panicked. Proof faf66aab
also covers growing an owned string in a row and returning another string.
A direct replacement of a gathered row failed on native and Wasm because
it dropped the prior contents a second time. A reservation for 47 rows
still failed after 8 IDs in native code and Wasm. Proof 19be6373 covers
allocation of slot metadata and exhaustion of the last generation.

Implementation 7bf6570a validates the complete method signature, checks
callback exclusivity from the contract and uses a scoped SoA borrow for
single-row callbacks. Handle-based access checks the incoming generation.
Indexed pairs receive stable IDs interleaved with mutable rows. Commit
1af746e8 reserves both slots and dense storage, preserving FIFO reuse and
permanent retirement. The generated API reference includes these methods.
The spec inventory still has 57 standard files and 195 packages.

Eight API cases passed in 13.237 s and the eight earlier callback cases
passed in 8.308 s. Positive clients ran through the VM, JIT, native code
and Wasm, and invalid programs went through check. All nine VM allocation
and retirement tests, the LLVM overflow/rollback case, strict library Clippy
and both generated-document checks passed. Debug CLI build took 28.78 s
including lock contention and produced 166,596,144 bytes. Table statistics,
the corresponding self-hosted methods and release qualification remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 CARGO_TARGET_DIR="$PWD/target"
python3 -B tools/gen_v007_api_docs.py
python3 -B tools/spec_facts.py --write
cargo test --locked --offline -p slime-vm --test reserved_slots --test l11_fallible_growth --test l11_review_growth_adversarial
cargo test --locked --offline -p slime-llvm --test c03_limits_parity collections_ir_uses_checked_mul_grow_slots_rollback_and_ptrdiff_guard
cargo clippy --locked --offline --no-deps --lib -p slime-check -p slime-mir -p slime-lower -p slime-vm -p slime-cranelift -p slime-llvm -- -D warnings
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-lower/tests/table_api.py -v
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-lower/tests/table_callbacks.py -v
wc -c target/debug/slime
python3 -B tools/gen_v007_api_docs.py --check
python3 -B tools/spec_facts.py --check
```

### Table statistics and storage invariants

Proof 3af526ec passed the ordinary capacity control but rejected stats with
E0323. The existing buffer_capacity test caught a separate regression at
16812ed3. The verifier must reject BufferCapacity applied to a generational
table. Inventory change 20724123 pins the original operation in position 35
and adds one distinct operation in position 36. The new counts are exactly
37 rvalues and 230 operations. No old operation or existing test was removed.
Proof 5eecb436 checks both sides of the storage distinction and the growth
counter after restoring a saved world. Proof 5bfc7f9e exposed disagreement
on the first insert into a zero-capacity table.

Implementation d935c82c gives TableMetric a separate verification rule and
reads typed counters on the VM, JIT and both LLVM targets. Snapshot values
use pointer-width integers. The live byte count is the logical sum of the
MIR columns per row times live rows, excluding indirect payloads and spare
storage. Native and Wasm reserve four more bytes at the end of the reverse
index for the growth counter, keeping the table header ABI intact. Saved
worlds with growth history now use value tag 19. Old tag 17 remains readable
with a zero counter and still encodes tables that have never grown. Older
readers cannot load the new tag.

On macOS 27.3.1 arm64 with Rust 1.100.1, Clang 23.1.8, Slime 0.0.10,
Python 3.15.3 and Node 26.15.1, all five clients passed in 7.275 s on the
VM, JIT, native and Wasm. Nine MIR checks, two resumed-world checks, two
reserved-slot cases, the LLVM growth rollback case and strict Clippy passed.
Debug CLI build took 23.13 s and produced 166,654,688 bytes. API generation
and spec facts checks passed. Self-hosted statistics and release qualification
are separate work.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-lower/tests/table_stats.py -v
cargo test --locked --offline -p slime-mir --test buffer_capacity --test table_metrics --test v01_op_table
cargo clippy --locked --offline --no-deps --lib -p slime-mir -p slime-check -p slime-lower -p slime-vm -p slime-cranelift -p slime-llvm -- -D warnings
cargo test --locked --offline -p slime-vm --test table_stats_snapshot --test reserved_slots
cargo test --locked --offline -p slime-llvm --test c03_limits_parity collections_ir_uses_checked_mul_grow_slots_rollback_and_ptrdiff_guard
cargo clippy --locked --offline --no-deps --lib -p slime-vm -p slime-llvm -- -D warnings
wc -c target/debug/slime
python3 -B tools/gen_v007_api_docs.py
python3 -B tools/spec_facts.py --check
```

### Complete the current standard-library VM suite

The previous compiler executed 124 of 131 standard tests successfully.
Four UI cases failed on UTF-8 imports and checked truncation. The iterator
failed an assertion, SIMD indexed an unresolved-width array, and serde
could not expand a generic schema. The ordinary cast control passed.
Independent proofs 6ca03873, 14cd1b21, 8676cd45, 649ecad7 and 7429deef
also cover test isolation, copied iterator state, separate constant widths,
different generic calls per projected field and parsing with failed writes.

69856aa9, 7c29839b, 5be0c23f and 1f081656 load local standard imports,
lower iterator control flow, infer constructor widths from their consumers
and specialize projected calls during descriptor expansion. These changes
preserve the mutable state of each iteration without changing a copied
source. All 11 execution, 5 reflection and 14 generic checks passed.

On macOS arm64 27.3.1 with Python 3.15.3, Rust 1.100.1, Clang 23.1.8 and
the release Slime 0.0.10 seed, build times were 14.04 s, 5.28 s and 4.81 s.
Stages two and three matched byte for byte in both C and machine code.
The executable grew from 882,728 to 882,792 bytes. Emitted C grew from
2,370,426 to 2,410,035 bytes. Timings are observations on a shared machine.

With SLIME pointing to the seed and Clang first on PATH, run from the
implementation root, then the aggregate checkout at 55ad7318 for the scan.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/stdlib/$d; done
root=target/z03/stdlib
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/stdlib_execution.py
python3 -B compiler/tests/reflection_checks.py
python3 -B compiler/tests/generic_calls.py
cd "$AGGREGATE"
# Run from the aggregate worktree with the same absolute Z03_SLIMEC
python3 -B - <<'PY'
import subprocess,json,os,glob
for pattern in ('std/*.slime','packages/*/src/*.slime','examples/*.slime'):
 files=sorted(glob.glob(pattern));bad=[]
 for f in files:
  p=subprocess.run([os.environ['Z03_SLIMEC'],'check',f],capture_output=True,text=True,timeout=8)
  if p.returncode:
   bad.append(f)
   print(f,(p.stdout+p.stderr)[:165])
 print(len(files)-len(bad),len(files),pattern)
PY
python3 -B - <<'PY'
import glob,json,os,subprocess
passed=total=0
for path in sorted(glob.glob('std/*.slime')):
    p=subprocess.run([os.environ["Z03_SLIMEC"],"test",path,"--json","--no-record"],text=True,capture_output=True,timeout=20)
    report=json.loads(p.stdout)
    passed+=report["passed"]
    total+=report["executed"]
    if p.returncode:
        print(path,report["failed"],sorted({case["error"] for case in report["tests"] if case["error"]}))
print(passed,total)
PY
```

The generated second-stage compiler checked 57/57 standard modules,
312/312 package sources and 8/8 examples. Its VM passed all 131/131
standard tests. The package and example counts measure checking only.
The direct scalar, iterator, width, projection and parse clients also ran
through generated C. Generic projection dispatch covers direct arguments
from fields of a type parameter. Nested schema paths, native coverage of
the full library, exact stage agreement and speed qualification remain open.

### Native table owners and callbacks

Proof 68b8dc45 kept a scalar C control and used the dense-table expectations
against emitted C. The previous compiler failed on an unknown table type.
After 8106b2ef the native client behavior passed. Allocation probe 9145c631
then exposed 18 outstanding buffers on moves, replacement, early returns and
loop exits. Additional controls 0b345ca4 and 59b5774e caught a double release
through a forwarding function, missing call-chain move diagnostics and a
skipped temporary guard. 35fc781b passed these controls. aab5d727 exposed
eight remaining buffers from nested records. 408766a2 reduced the measured
balance to zero including moved records, replacement and disjoint fields.

The generated table uses a dense array and two-way slot map, FIFO generation
reuse and checked access to row widths. Iteration binds mutable rows by
address. Pair and retention callbacks preserve IDs during compaction and
duplicate live IDs trap. Scope guards cover direct owners and table fields
in nested records. The allocator probe calls the generated entry point with
the real C allocator and counts outstanding allocations.

On macOS arm64 27.3.1, Python 3.15.3, Rust 1.100.1 and Clang 23.1.8, all
11 native table, 2 lifetime, 1 borrow, 11 cleanup and 6 callable proofs
passed. SLIME is the release seed. TABLE_SEED is the updated Rust CLI
at cf814bcf with table reserve lowering.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/native-table/$d; done
root=target/z03/native-table
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
python3 -B compiler/tests/native_tables.py
SLIME="$TABLE_SEED" python3 -B compiler/tests/native_table_lifetime.py
python3 -B compiler/tests/table_borrows.py
python3 -B compiler/tests/scoped_cleanup.py
python3 -B compiler/tests/callables.py
```

Build observations were 13.79 s, 5.37 s and 4.88 s. Both stage comparisons
matched. The self-hosted binary grew from 882,792 to 916,344 bytes (+3.8%)
and emitted source from 2,410,035 to 2,480,193 bytes. Track this size increase
for qualification against the last qualified build. No performance or size
target is waived. Table metrics, extra callbacks, ownership in arbitrary
generic containers, descendant row allocations, full stage parity and
cross-platform qualification remain open.


### Rust bootstrap error patterns

Native runner development exposed E0320 on a nested Err pattern for
IoError.TimedOut in the Rust seed. The checker accepted the pattern but
MIR discarded the builtin namespace. 690cf5db and 06f33cf1 yielded two
passing controls and four expected-enum failures. 5d77be90 preserves
the checked namespace per constructor and compares its public error code.
The same name TimedOut denotes code 11 for I/O and 17 for databases.

Darwin arm64, macOS 27.3.1, Rust 1.100.1, LLVM/Clang 23.1.8, Node 26.15.1.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --locked --offline -p slime-lower --test builtin_error_patterns
cargo clippy --locked --offline --no-deps -p slime-check -p slime-lower --lib --test builtin_error_patterns -- -D warnings
```

All six tests passed in 0.59 s, including comparisons in 32/64-bit VM,
checked JIT, actual native and Wasm execution. Both binaries returned
4321. The foreign namespace remains rejected. Strict focused Clippy
passed in 15.69 s. New native and Wasm probes were 33,544 and 83 bytes.
The old compiler could not produce either probe. No guarded performance
or platform qualification is inferred.

### Table callback exclusivity and checked statistics

Proof 13694445 showed that six row callback forms accepted a capture of
the mutating receiver. The Rust seed rejected each with E0404, while
independent tables were legal in all six. 606d75be rejects the conflicting
capture and adds runtime exclusion during native visits. It also implements
single-row and ID-bearing pair callbacks for both self-hosted execution paths.

Proof 6069c02b exposed missing VM and C methods for callback access and
statistics. ca400cab pinned defaults and nested row bytes. ed87a41a computes
the checked logical stride once per concrete row layout, including generic
instantiations. Independent columns omit padding between fields, while
nested records use ABI padding and narrow integers use the seed's MIR
width. Direct construction starts with eight slots. Zero-capacity insertion
grows to four. Snapshots preserve live length, capacity, holes, retired
slots, growth count and logical bytes. This also corrects a missed diagnostic
for a closure without the required explicit mutable row parameter.

macOS arm64 27.3.1, Python 3.15.3, Rust 1.100.1 and Clang 23.1.8.
Use the Slime 0.0.10 release seed in SLIME and the updated Rust CLI
from cf814bcf in TABLE_SEED. The three builds took 15.58 s, 5.78 s and
5.10 s. Stage two and stage three matched in both generated source and
binary. The focused suites passed 34/34 tests including negative controls.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/table-api/$d; done
root=target/z03/table-api
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/table_metrics.py
python3 -B compiler/tests/table_capture.py
SLIME_BIN="$Z03_SLIMEC" python3 -B crates/slime-lower/tests/table_api.py -k bad
python3 -B compiler/tests/native_tables.py
python3 -B compiler/tests/native_table_lifetime.py
python3 -B compiler/tests/tables.py
python3 -B compiler/tests/callables.py
```

The self-hosted binary grew from 916,344 to 933,640 bytes (+1.9%) and
emitted source from 2,480,193 to 2,524,980 bytes. Keep the original
qualification targets for comparison against a qualified build. The
observations here are incremental. Other target ABIs, columns conversion,
full native library execution and complete stage parity remain open.

## Native test discovery and execution

Darwin arm64, macOS 27.3.1, Python 3.15.3, Rust 1.100.1,
Clang 23.1.8, release seed Slime 0.0.10 as SLIME. TABLE_SEED is the
table-enabled Slime 0.0.10 used as the current Rust oracle.

Proofs 8485af8f and 7d4097df covered duplicate labels, filters, test-only
entry points, isolated failures and seeded counterexamples. Previously
the VM ran those tests and the native flag exited 2. An inherent method
hid behind a trait method, returning 41 on both stages against 42 on
the seed. 5d6ec082 selects inherent methods first and compiles one
executable per test file. Each test or property attempt runs in an
isolated process by declaration index. Native tests reuse the VM report
format, property generation and shrinking.

934f8a36 passed the exact-sized control and exposed five process defects
including deadlock, premature SIGPIPE and ignored deadlines. 6d0555cc
multiplexes bounded nonblocking pipes and waits for child exit within
the same deadline. 52202b50 failed all three new error and fixed-array
cases. 28de8f38 distinguishes declared error types from builtins, uses
the public I/O discriminants, and emits explicit array views.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/nz2/$d; done
root=target/z03/nz2
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_testing.py
python3 -B compiler/tests/native_pipes.py
python3 -B compiler/tests/stage_testing.py
python3 -B compiler/tests/stdlib_execution.py
export Z03_SLIMEC="$PWD/target/z03/nz2/s2/slimec"
mkdir -p target/z03/nz2/s2/slimec.std
python3 -B - <<'PY'
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import os,json,subprocess
def check(f):
 p=Path('target/z03/nz2/s2/slimec.std')/f.stem
 try:
    r=subprocess.run([os.environ["Z03_SLIMEC"],"test",f,"--backend","native","--json","--no-record","-o",p],capture_output=True,text=True,timeout=24)
    Path(str(p)+".log").write_text(r.stdout+r.stderr)
    j=json.loads(r.stdout or '{}')
    if r.returncode:
        reason=next((l.split('error: ')[1] for l in r.stderr.splitlines() if "error: " in l),r.stderr or str([t["error"] for t in j.get("tests",[]) if t["error"]]))
        print(f.stem, reason[:75])
    return j.get('passed',0), j.get('executed',0),int(r.returncode==0)
 except Exception as exc:
    print(f.stem,type(exc).__name__)
    return 0,0,0
files=sorted(f for f in Path('std').glob('*.slime') if 'test "' in f.read_text())
with ThreadPoolExecutor(max_workers=2) as pool:
 print('passed tests / executed / passing files', [sum(v) for v in zip(*pool.map(check,files))],len(files))
PY
```

The seed and two stages took 20.23, 6.57 and 5.48 seconds. Stage two
and three executables and emitted C were byte identical. Focused drivers
passed 10 native parity, 6 pipe, 8 VM runner and 11 library checks.
The stage binary grew from 933,640 to 950,504 bytes (+1.8%) and
generated C from 2,524,980 to 2,553,805 bytes. This is an incremental
size miss for qualification tracking. Original targets remain in force.

The native baseline is 82 of 131 standard tests in 32 of 57 files.
All 82 executed tests passed. The other 25 files failed C compilation
before execution, including missing native collections and capabilities,
aggregate equality, unresolved generic types and reflected projections.
These remain implementation gaps. The 131 VM passes are separate.

## Native aggregate comparisons and inferred storage

On macOS 27.3.1 arm64 with Python 3.15.3, Rust 1.100.1, Clang 23.1.8,
release seed Slime 0.0.10 (SLIME) and the table-enabled Rust 0.0.10
oracle (TABLE_SEED), fec45d92 exposed three invalid C comparisons.
189bcacd emits typed comparisons for records, enums, tuples, arrays,
slices, vectors, options and results. It evaluates operands once in
source order, only reads active fields, and honors numeric equality for
signed zero. The helper queue allows nested comparisons without emitting
one copy of the comparison code for each use.

96c7cee1 exposed four additional native compilation failures. d61d69eb
preserves tuple element types, named payload widths, owned string
conversion and addresses of mutable slice descriptors. 115582a7 failed
in both engines. The VM rounded at the wrong width and C passed a double
pointer for a float. 3d59bc92 constrains the local initializer when a
function argument determines its floating-point width.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/structural/$d; done
root=target/z03/structural
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_testing.py
python3 -B compiler/tests/native_scalar.py
python3 -B compiler/tests/native_equality.py
python3 -B compiler/tests/native_inference.py
python3 -B compiler/tests/stdlib_execution.py
python3 -B compiler/tests/native_records.py -v
```

Seed, stage two and stage three took 18.74, 6.35 and 5.33 seconds.
Stage two and three C and executables were byte identical. The stage
grew from 950,504 to 967,288 bytes (+1.8%), emitted C from 2,553,805
to 2,572,950. Track the incremental size miss for final qualification
against the original target. All 29 focused tests passed. The additional
records driver passed 16 tests across ten library files on both engines
in 3.67 s. This brings cumulative native coverage to 98 of 131 tests
in 42 of 57 files. The previous 82 passes were not repeated in this
focused run. Collections, I/O, deferred callback inference and some
reflected serializers remain implementation work.

Width conflict repair 06ddc8f3 follows review.
0e0da561 originally passed a compatible reuse but failed three invalid
argument probes. The compiler accepted a second incompatible width,
yielding a mismatched C pointer. It now diagnoses E0301 on concrete
argument mismatches before generation. On the same machine and tools
the focused checks and independent shadowing case passed. Stages two
and three were identical at 967,288 bytes each. C grew to 2,574,913
bytes. Build times were 15.71, 6.43 and 5.82 seconds.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/width/$d; done
root=target/z03/width
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_width_conflicts.py
python3 -B compiler/tests/native_scalar.py
python3 -B compiler/tests/native_records.py
python3 -B compiler/tests/library_types.py
python3 -B ../jan-z03aa-independent/compiler/tests/review_float_shadow.py "$Z03_SLIMEC"
```

## Ordered native maps and sets

On macOS 27.3.1 arm64, Rust 1.100.1, LLVM/Clang 23.1.8,
Python 3.15.3, release Slime 0.0.10 (SLIME) and the table-enabled
Rust oracle (TABLE_SEED), 3b6869f8 failed all eight C clients on missing
types. Their VM controls passed. 56500fb8 requires both declared map
tests by name and the single set test after reconciling the prior VM
output and the source declarations.

9a89ff97 implements the half-loaded ordered hash index, checked growth,
typed structural keys, explicit ordered and swap deletion, read-only
string lookups, iteration, cloning and record ownership in C.
ba18f414 measured 46 outstanding allocations on text replacement,
clear and ownership transfer. 7a8c0d83 caught two missing move errors.
a4270fc3 reduced the allocator imbalance to zero and distinguishes
insertion from borrowed lookup. The newly executable pattern sort then
exposed ignored slice swaps. e52b7bc3 failed both offset and bounds
controls before ee93d6bb implemented checked swaps.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/maps/$d; done
root=target/z03/maps
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_maps.py
python3 -B compiler/tests/native_order_lifetime.py
python3 -B compiler/tests/native_map_moves.py
python3 -B compiler/tests/native_slice_swap.py
python3 -B compiler/tests/native_table_lifetime.py
python3 -B compiler/tests/native_equality.py
python3 -B compiler/tests/associative.py
for f in graph verify; do
  "$Z03_SLIMEC" test "std/$f.slime" --backend native --no-record --json -o "$root/$f"
done
```

The seed and stages took 18.07, 9.32 and 7.17 s. Generated C and
binaries were byte identical across stages, growing from 2,574,913
to 2,621,896 bytes and 967,288 to 984,168 bytes (+1.7%) respectively.
Keep the original qualification targets. The first stage-two run
reported two native client failures with empty stderr. Both passed
in isolation and in the complete focused driver on the unchanged
binary. Track the unexplained intermittent failure for stabilization.
All 27 focused driver tests passed when rerun. The graph, verification,
collections, map and set files add 20 native passes, for cumulative
coverage of 118 of 131 in 47 of 57 standard files. Other files were
not rerun here. Full entry/view APIs, all ownership cases, reflected
serializers, callbacks and native I/O remain open.

### Native reflection and serializer branch selection

Proof `c80a5719`, implementation `153dd601`. The previous compiler emitted
incompatible branches for each concrete field. A mixed packet and all
four standard clients failed native compilation. The ordered side effects
control passed. Both inline tests passed on the independent Rust seed.

On macOS 27.3.1 arm64, LLVM/Clang 23.1.8, Rust 1.100.1 and Python
3.15.3, use the release Slime 0.0.10 compiler for `SLIME` and the
table-enabled debug build for `TABLE_SEED`.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/reflection/$d; done
root=target/z03/reflection
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_reflection.py
python3 -B compiler/tests/reflection_checks.py
python3 -B compiler/tests/stdlib_execution.py LibraryExecution.test_reflected_argument_dispatch LibraryExecution.test_generic_parse LibraryExecution.test_serde
```

Elapsed times were 17.54, 7.36 and 6.30 seconds. Stages two and three
matched byte for byte. The binary grew from 984,168 to 984,344 bytes
and generated C from 2,621,896 to 2,630,118 bytes. This is an incremental
comparison. The 11 selected checks passed. CLI, TOML, XML and YAML now
pass on both self-hosted execution paths, raising cumulative native
coverage to 122 of 131 standard tests across 51 of 57 files. Serde
still emits unresolved generic instances in C. Option, result, vec, HTTP
and stream I/O remain open too. No full qualification here.

### Distinguish test failure from compiler process failure

Proof `ead5044a`, implementation `c5f9dc0d`. A compiler that returned 1
silently produced one newline of stderr. A deliberately failing test
lost its JSON report in the comparison assertion. The passing compiler
control succeeded. All three and the duplicate-label regression pass
after reporting the compiler exit code, both streams and test engine.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/process/$d; done
root=target/z03/process
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_diagnostics.py
python3 -B compiler/tests/native_testing.py NativeTesting.test_failures_and_duplicate_labels
```

Same machine and tools as the preceding reflection run. Compiles took
15.97, 6.28 and 6.00 seconds. Stage two matched stage three. Relative
to `9d292497`, binary bytes changed from 984,344 to 984,392 and C bytes
from 2,630,118 to 2,630,762. The occasional blank failure was not
reproduced on that parent. The affected mixed layout example compiled
in 72 fresh directories, with the same C hash every time and a zero
status on all direct executable runs. The cause remains open. These
changes expose failures without changing exit codes or retrying tests.

### Generic reachability, reflected defaults and native serde

Proof `5c1b82d4`, `3afeee75`, `cbf960dd`. Implementation `020d6a22`
and `99581ee0`. The optional-field control passed before changes.
An unused generic call from a discarded branch produced an invalid C
layout for a row with no option fields. Nested defaults and type mismatch
failed in the interpreter. The C backend treated FmtError.BufferTooSmall
as a field of an integer. The independent Rust seed passed all seven
small clients. The native backend now queues concrete bodies on demand.
MIR and C construct the same typed field and variant defaults.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/defaults/$d; done
root=target/z03/defaults
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_specialization.py
python3 -B compiler/tests/native_defaults.py
python3 -B compiler/tests/native_default_values.py
python3 -B compiler/tests/generic_receivers.py
python3 -B compiler/tests/native_records.py
python3 -B compiler/tests/reflection_checks.py
```

Same machine and tools as above. Stages took 17.01, 6.06 and 5.67 seconds.
Stage two and three matched, including generated C. Relative to
`8efcd6e4`, binary size rose from 984,392 to 1,001,576 bytes (+1.75%),
generated C from 2,630,762 to 2,671,668 bytes. Track the size increase
against the original 1% target during qualification.

All 27 selected driver tests passed. These include defaulting a nested
record, constructing enum payloads and arrays, full standard serde and
a successful JSON decode into a new record. Cumulative native coverage
is 123 of 131 tests in 52 of 57 standard files. Remaining files are
option, result, vec, HTTP and stream I/O. Imported schemas and the full
matrix of recursive and owning default layouts remain unqualified.

### Nested callback return inference and optional layouts

Proof `93c07c45`, `915e7400`, `cd36b49f`, `a1ad01dd`.
Implementation `9965216a`, `81221353`, `1947e01a`. The plain callback
passed, while optional outputs and slices of optionals failed native
compilation. A wider Result payload compared equal only because both
sides truncated. Unpacking and comparing to 4,294,967,303 failed.
Conflicting branch payloads passed the checker. An intermediate build
also found duplicate registrations of the runtime string option.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/optional/$d; done
root=target/z03/optional
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_optional_callbacks.py
python3 -B compiler/tests/native_callback_types.py
python3 -B compiler/tests/callables.py
python3 -B compiler/tests/generic_calls.py
python3 -B compiler/tests/native_optional_storage.py
```

Same host and tools. Seed, stage two and stage three took 19.24, 9.10
and 7.50 seconds. Compared to `8daee2f9`, the binary grew from 1,001,576
to 1,001,672 bytes and C from 2,671,668 to 2,682,283 bytes. The last
two stages were byte identical. All 30 driver checks passed including
three E0301 controls. The option and result suites raise cumulative
standard native coverage to 125 of 131 tests across 54 of 57 files.
Vector drain, HTTP and stream I/O are still open. Independent review
of the previous change captured status 126 during child setup.

### Native process setup and launch errors

Independent review of `8daee2f9` captured status 126 for the standard
interner, with no child stderr. Both the child process-group update
and descriptor duplication used 126 for setup errors, so the precise
failing call was ambiguous. Proof `d211f2da` verified a real program
exit of 126 with distinct streams, a new process group and closed
parent descriptors. A missing executable incorrectly looked like a
program exiting with 127. The production process runtime reports
NotFound. Implementation `a073d697` replaces both child-side setup
paths and the competing parent group change with POSIX spawn file
actions and attributes. A launch error no longer masquerades as an
exit from an executed test.

Same host as above. Start with `Z03_SLIMEC` pointing to the preceding
`1a700cb3` stage two. Only the embedded POSIX runtime changed.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in s2 s3; do mkdir -p target/z03/spawn/$d; done
root=target/z03/spawn
time "$Z03_SLIMEC" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_spawn.py
python3 -B compiler/tests/native_pipes.py
python3 -B compiler/tests/native_diagnostics.py
"$Z03_SLIMEC" test std/interner.slime --backend native --no-record --json -o "$root/interner"
"$root/interner" 0
```

Stages took 5.49 and 5.20 seconds. Generated C and executables matched
byte for byte. The binary grew from 1,001,672 to 1,002,248 bytes and
the source from 2,682,283 to 2,683,343 bytes. All 12 process controls
passed. The interner passed through the native driver and as a direct
executable. This focused check does not quantify failure frequency
or qualify other host platforms.

### Console diagnostics and first-class ranges

Proof commits fe8dd048, d94be1e2 and aa0ef5be. Implementation commits
3b87fcc0, 4c8e24fb and 76f815db. The prior stage silently accepted
Console.println and Console.print and could not compile Vec.drain in
std/vec.slime. Invalid Console operations now fail checking. The VM
keeps eprintln separate from stdout. Both engines use checked integer
cursors for stored and adapted ranges. They preserve adapter order and
avoid counting past the maximum integer even for inclusive spans.

Darwin 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8 and Python 3.15.3.
SLIME is the 0.0.10 release bootstrap and TABLE_SEED the table-aware
development compiler.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/ranges/$d; done
root=target/z03/ranges
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_console.py
python3 -B compiler/tests/native_ranges.py
python3 -B compiler/tests/native_range_values.py
python3 -B compiler/tests/std_runtime.py Runtime.test_mutable_ranges
```

All ten focused checks passed including strided drain, signed steps,
u128 values, invalid stride traps and the original vector library case.
Generated C and executables matched across stages two and three, built
in 6.02 and 5.43 seconds. Against 72a2a2a4, C grew from 2,683,343 to
2,707,892 bytes and the binary from 1,002,248 to 1,018,920 (+1.66%).
The size increase remains open for qualification against the guarded
baseline. Cumulative native library coverage is 126/131 in 55/57 files.
HTTP and io_stream still fail to compile. The Rust seed has a separate
wide range lowering failure, so the u128 test uses independent values.

### Native standard library execution milestone

Proof commits b0617b79 and bbfc5218, implementation 62e726f9. HTTP and
io_stream previously failed native compilation on unreachable File and
TcpStream declarations. Match on a trait method result then exposed a
second defect. The call returned Option<Vec<u8>> while the temporary
was declared as a byte. The native worklist now follows test or program
entry points, calls, callback references, conversions and layout fields.
Checked declaration identity selects the method and its return type.
The checker still sees the entire source.

Darwin 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8 and Python 3.15.3.
SLIME is the 0.0.10 release seed. TABLE_SEED is the table-aware debug
compiler. PREVIOUS is the preceding stage-two compiler at 0ed8b838.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/streams/$d; done
root=target/z03/streams
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_streams.py
python3 -B compiler/tests/native_testing.py
python3 -B compiler/tests/native_table_lifetime.py
python3 -B compiler/tests/callables.py
python3 -B compiler/tests/early_returns.py EarlyReturn.test_convert_result_error_only_on_failure EarlyReturn.test_distinct_conversions_into_same_error
"$PREVIOUS" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/z03/s2
mkdir -p target/z03/second target/z03/s2.std
target/z03/s2 build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/z03/second/slimec
cmp target/z03/second/slimec "$root/s2/slimec"
cmp target/z03/second/slimec.c "$root/s2/slimec.c"
for f in std/*.slime; do
    grep -q 'test "' "$f" || continue
    out=target/z03/s2.std/$(basename "$f" .slime)
    target/z03/s2 test "$f" --backend native --json --no-record -o "$out" >"$out.log"
done
python3 - <<'PY'
from pathlib import Path
import json
reports = [json.loads(p.read_text()) for p in Path('target/z03/s2.std').glob('*.log')]
assert len(reports) == 57
assert sum(r['passed'] for r in reports) == sum(r['executed'] for r in reports) == 131
PY
```

All 131 tests executed and passed natively in 57/57 standard library
suites, including the five remaining cases. The 25 focused checks passed.
The corpus scan used two workers, with the serial equivalent shown above.
The prior bootstrap and the Rust seed converged on identical stage-two
binaries and C, also equal to stage three. Rust-seeded stages two and
three took 6.64 and 5.78 s. C shrank from 2,707,892 to 2,682,255 bytes,
the binary from 1,018,920 to 1,002,408 bytes. The library tests cover
in-memory stream, protocol and response handling. Live socket, TLS and
file capability parity, stage agreement across the full corpus, package
execution, and speed and size qualification remain separate work.

### Concrete receiver binding in generic callers

Proof 354c2373 and fix 6cffabc0 on the same host and toolchain.
Review found that a call on T with a named trait bound did not carry
the concrete implementation into a specialized caller. The prior VM
rejected the call and C emitted a byte for a tagged return. A type
with only a same-named inherent method incorrectly passed checking.

```sh
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/bound/$d; done
root=target/z03/bound
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/native_bound_receivers.py
python3 -B compiler/tests/native_streams.py
python3 -B compiler/tests/native_testing.py NativeTesting.test_method_dispatch
```

Nine checks passed. The independent two-receiver callback case also
produced zero in the seed, stage-two VM and native program. Each generic
caller now selects its own checked trait method. Ordinary declarations
still use the original resolution path. This covers direct named bounds
on concrete nominal receivers. General blanket implementations,
where-clauses and associated type projection remain outside this proof.
Rust-seeded stages two and three took 6.14 and 5.63 s with matching
C and binaries. C grew from 2,682,255 to 2,709,787 bytes and binary
from 1,002,408 to 1,019,016 (+1.66%). Size remains open against the
guarded qualification baseline.

## Integer package clients

Proofs 42b20a34 and 857b6973, repair eb5c9ae7. Darwin 27.3.1 arm64,
Clang 23.1.8, Python 3.15.3 and the Rust Slime 0.0.10 release seed.
Initial VM failures included unknown min and wrapping_shr on package
code. C produced -130 for a signed byte shift whose result is 126 and
zero for an excessive count that should trap. The checker now resolves
integer selection and shift methods with typed operands. Both engines
operate at receiver width, truncate shifted bits and restore the sign.
Ordinary excessive counts trap while wrapping and rotation use a count
modulo the bit width.

```sh
"$TABLE_SEED" check compiler/src/main.slime
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/clients/$d; done
root=target/z03/clients
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/package_clients.py
python3 -B compiler/tests/numeric_methods.py
python3 -B compiler/tests/math_calls.py
```

Six client checks including 64 independently calculated rotations and
wrapping shifts, seven numeric controls and seven math controls passed.
The five package files midi_vlq, pbm_row, hampel, ip_cidr and lens_core
pass in the VM and native execution. The final package command was rerun
after including lens_core. Seed, stage two and stage three builds took
19.46, 6.70 and 5.82 s. Stages two and three matched byte for byte.
Relative to c2e39e08, binary grew from 1,019,016 to 1,019,224 bytes,
C from 2,709,787 to 2,722,564 bytes. Signed 128-bit operations,
manifest dependency loading, remaining package parity and guarded
performance qualification remain open.

## Indentation-sensitive expressions

Proof 7638f92d, repair eaf57008. Darwin 27.3.1 arm64, Clang 23.1.8,
Python 3.15.3 and the Rust Slime 0.0.10 release seed. Before repair the
two self-hosted engines returned 50 and -20 for multiline subtraction
where the Rust compiler produced 40 and -33. A tab-indented expression
gave 20 instead of 19. Equal-indent negative tails passed before repair.

```sh
"$TABLE_SEED" check compiler/src/main.slime
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/line/$d; done
root=target/z03/line
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/leading_operators.py
```

All five checks pass, including eight real test bodies across convex_hull,
line_reduce, polygon_simple and datetime_tz in VM and native execution.
The parser indexes indentation changes once per source and compares
the prospective continuation to the left operand. Tabs advance to the
next multiple of four. This includes ambiguity between leading minus
and negation, and between logical OR and a parameterless closure.
Other parser parity and package dependency loading remain open. Seed,
stage two and stage three builds took 17.00, 5.99 and 5.56 s, with
identical last two outputs. Relative to 95b3ae4c the compiler binary
is unchanged at 1,019,224 bytes and C grew from 2,722,564 to 2,728,483
bytes. Guarded size and performance qualification remain separate.

## Local path dependencies

Proofs dc5fbb71, 6f542787 and 68460183, implementation 216eb2ec.
Darwin 27.3.1 arm64, Clang 23.1.8, Python 3.15.3 and Rust Slime
0.0.10. Use a release Rust seed with str.view_utf8 (tested with
44fc823d) as SLIME and a current Rust compiler as TABLE_SEED.
Before repair a standalone client passed but transitive score dispatch
failed. Cycles and missing manifest paths were accepted. An intermediate
check revealed invalid UTF-8 still reached MIR translation.

```sh
"$TABLE_SEED" check compiler/src/main.slime
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/paths-final/$d; done
root=target/z03/paths-final
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/path_packages.py
python3 -B compiler/tests/module_calls.py
python3 -B compiler/tests/leading_operators.py
```

Eight dependency checks, four module checks and five continuation
checks passed. Path dependencies use the standard TOML parser, an
iterative postorder walk and each library's own source entry. The
consumer runs without including dependency test bodies. The graph
rejects missing paths, name mismatches, cycles, implicit transitive
imports and ungranted effects. audio_graph, cli_args, csv_table,
db_postgres, db_sqlite, http_head and wal_frame ran in the VM and
native backend. Rust, second and third stage builds took 19.90, 8.94
and 7.09 s. Stages two and three matched byte for byte.

Relative to a9f56950 the binary grew from 1,019,224 to 1,069,928
bytes (+4.97%) and C from 2,728,483 to 2,842,963 bytes. This is over
1% locally. Keep size and speed qualification open. This covers
relative local paths, the manifest directory and its src folder,
empty capability grants and distinct module names. Registry fetching,
workspace and lock resolution, alternate dependency names, nonempty
grants and general package-name disambiguation are outside this proof.
Native execution of edge_science and parity for remaining consumers
including dataframe are still open.

## Owned UTF-8, inferred vector elements and slice storage

Proofs 1a7c931c and 4bd17dcd. Repairs 4b570be6 and fa435654.
Darwin 27.3.1 arm64, Clang 23.1.8, Python 3.15.3, release
Rust seed 44fc823d as SLIME and current Rust CLI as TABLE_SEED.
The VM previously could not call String.from_utf8. Native code
mistook the result for a byte. Unannotated vectors and slice
bindings of array literals produced incompatible C initializers.

```sh
"$TABLE_SEED" check compiler/src/main.slime
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/storage/$d; done
root=target/z03/storage
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/owned_utf8.py
python3 -B compiler/tests/collection_storage.py
python3 -B compiler/tests/text_views.py
```

Five owned conversion checks (including the real cache package),
three collection storage checks and six borrowed text controls passed.
Tests distinguish invalid sequences from U+FFFD and confirm that
mutating the input cannot alter the owned string. Each vector push
constrains its own lexical initializer. Literal-backed slices have
separate array storage in the surrounding block.

Seed and stages two and three built in 18.20, 6.77 and 6.06 s. The
last two stages produced identical binaries and C. Relative to
b1d39d80 the executable grew from 1,069,928 to 1,070,040 bytes,
and C grew from 2,842,963 to 2,852,533 bytes. General inference for
empty collections, duplicate module paths between dependencies,
parallel reductions in dataframe and guarded qualification remain open.

### Dependency-local child modules

Proof 0db7f50e and implementation 012eaeb1 on macOS 27.3.1 arm64,
Rust 1.100.1, LLVM Clang 23.1.8, Python 3.15.3. Use the native Slime
seed from 44fc823d as SLIME and the table-aware test seed as TABLE_SEED.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/scopes-final/$d; done
root=target/z03/scopes-final
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/package_scope.py
python3 -B compiler/tests/module_calls.py
python3 -B compiler/tests/path_packages.py
```

The previous stage rejected two unrelated dependencies with their own
detail module, and the edge_science and tensor pair with separate gpu
modules, as E0204. Local calls and imports now use the owning dependency
through checking, MIR and C. The independent consumer gets 11, 13 and 41
from distinct modules. Module calls (4), package path controls (8) and
package scopes (3) passed, including native edge_science and the existing
denial of transitive imports. Stage two and three C and binaries matched
byte for byte. Local elapsed times were 18.03, 6.65 and 5.88 seconds.
Stage two was 1,070,136 bytes (+96 relative to 424261bd), generated C
2,859,063 (+6,530). These runs qualify local path resolution in the
tested packages only. Registry transport and release timing remain open.

### Parallel expressions and dataframe execution

Proofs 4fc71a9e and 535d4d4a. Implementations 3bec3b43 and f30237b3.
On macOS 27.3.1 arm64 with Rust 1.100.1, Clang 23.1.8 and Python 3.15.3,
set SLIME to the release seed from 44fc823d and TABLE_SEED to the
reference CLI at 0f02d33e. The latter includes the independent
[narrow-sum and worker-storage repair](reduction-seed.md).

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/parallel-final/$d; done
root=target/z03/parallel-final
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/parallel.py
python3 -B compiler/tests/collection_storage.py
python3 -B compiler/tests/module_calls.py
python3 -B compiler/tests/scoped_cleanup.py
```

The prior compiler discarded contributions (unit on VM, zero in C),
failed to bind the index and value separately and accepted overlapping
output accesses. The VM now visits elements deterministically and
groups floating partials with the midpoint tree. C runs up to four
workers per outer reduction, joins them and merges sibling results in
tree order. Nested reductions keep their caller's worker. Signed and
unsigned sums wrap at their declared width. Field-free disjoint writes
use the lexical index binding, and captured overlapping slices fail.
Array-backed views retain the element type even when empty.

Eight parallel cases, three collection storage cases, four module controls
and eleven cleanup cases passed. The dataframe package test ran on VM
and native, covering filtering, grouped sums, stable sorting and empty
inputs. Stage two and three binaries and generated C were byte-identical.
Build times were 19.57, 6.95 and 6.25 seconds. Stage two was 1,087,416
bytes (+1.61% since 7bed378d), generated C 2,908,303 bytes (+49,240).
Track compiler size in qualification. This host proof does not cover
all worker capabilities, columns projections or other targets. A separate
parser discrepancy on bare assignment after a match arrow remains open.

### Match arm assignments

Proof e26864b1 and implementation 531dfa08 on arm64 macOS 27.3.1,
Rust 1.100.1, Clang 23.1.8 and Python 3.15.3. Use the release seed
44fc823d as SLIME and 0f02d33e as TABLE_SEED.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/arms-final/$d; done
root=target/z03/arms-final
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/match_assignments.py
python3 -B compiler/tests/scoped_cleanup.py
```

Braced assignments worked before the change. An unbraced arm dropped
the RHS and operator, left [8, 9] unchanged and accepted a boolean
assigned to i32. The parser now uses a normal assignment inside a
single-statement block. VM and native return [13, 36], evaluate the
selected RHS once and reject a mismatched type with E0301. Four
assignment tests and eleven cleanup tests passed. Stages two and
three produced identical binaries and C (19.04, 6.66 and 5.88 s).
Binary size stayed at 1,087,416 bytes. Generated C grew 2,086 bytes
to 2,910,389. Other parser forms and release qualification remain open.

### Fixed arrays in constants

Proof ad1543ab and 7ca4cc2d, implementation ad593a3e and fbdc41f3,
on arm64 macOS 27.3.1, Rust 1.100.1, Clang 23.1.8 and Python 3.15.3.
Use release seed 44fc823d as SLIME and 0f02d33e as TABLE_SEED.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/constants-final/$d; done
root=target/z03/constants-final
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/constant_arrays.py
python3 -B compiler/tests/constant_expressions.py
python3 -B compiler/tests/constant_widths.py
"$Z03_SLIMEC" check packages/media/src/lib.slime
"$Z03_SLIMEC" check packages/mobile_core/src/lib.slime
```

Scalar constants already worked. Imported literal arrays previously read
as empty values on the VM and failed C compilation. Incorrect lengths
and element types in declarations escaped checks. The checker now
validates declarations, including unused ones, and reuses the same
typed literal tree for each reference. Both engines executed nested
arrays and the web, object_store and dispatch_live package tests.
Seven array cases, eight expression cases and three width cases passed.
Stage two checked 68 media modules and two mobile_core modules.
Earlier VM probes of those two packages stopped near 30 seconds due
to high memory use. Their full execution remains open.

Stages two and three produced identical binaries and generated C.
Builds took 18.65, 8.20 and 8.23 seconds. Stage two grew from 1,087,416
to 1,104,088 bytes (+1.53%), with C growing from 2,910,389 to 2,927,126
bytes. Binary size remains a qualification issue.

### VM indexed places and linear scans

Proof c2bdb262 and d86ece94, implementation 4eced3a5 and 734c2a3e,
on arm64 macOS 27.3.1, Rust 1.100.1, Clang 23.1.8 and Python 3.15.3.
Use release seed 44fc823d as SLIME and 0f02d33e as TABLE_SEED.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/indexed/$d; done
root=target/z03/indexed
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/vm_projection_cost.py
python3 -B compiler/tests/collection_storage.py
python3 -B compiler/tests/constant_arrays.py
"$Z03_SLIMEC" test packages/mobile_core/src/lib.slime --json --no-record
"$Z03_SLIMEC" test packages/mobile_core/src/lib.slime --json --no-record --backend native --rt compiler/rt/slime_selfhost_rt.c -o "$root/mobile"
```

Previously a 256-element array update and scan requested 50,552,971
bytes, the push test 31,513,788 and indexed fields 50,626,456. Each
doubling of input roughly quadrupled the allocation traffic. Scalar
copies passed, but the borrow checker rejected a saved fixed array
and the VM copied entire containers to read one item. The interpreter
now borrows roots for projections and updates the selected value in
place. MIR keeps a local field on its index for read and writeback.
A saved fixed array of Copy elements remains independent, while a live
slice of the same type prevents mutation. Index side effects run once.
All three allocation probes passed the linear scaling check. The test
measures requested bytes, not peak live allocations.

All five projection cases, three collection cases, seven constant
cases and the four mobile_core tests on both engines passed. Stages
two and three produced identical C and binaries. Build times were
20.46, 7.89 and 7.15 s. Binary size rose 368 bytes to 1,104,456,
generated C grew 15,706 bytes to 2,942,832. Peak VM memory remains
high on mobile workloads. Full temporary cleanup, deeper projections,
the media package and release qualification remain open.

### Module-qualified records, methods and branch payloads

Proof 8cc45067, 14f00130, 688b4b81 and bb359c75. Implementation
cb663197, 1044212f, e1e9b45c and f9400a2d. On arm64 macOS 27.3.1
with Rust 1.100.1, Clang 23.1.8 and Python 3.15.3, use release seed
44fc823d as SLIME and 0f02d33e as TABLE_SEED.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/paths/$d; done
root=target/z03/paths
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/record_paths.py
python3 -B compiler/tests/generic_receivers.py
python3 -B compiler/tests/nominal_execution.py
"$Z03_SLIMEC" test packages/media/src/lib.slime --json --no-record --backend native --rt compiler/rt/slime_selfhost_rt.c -o "$root/media"
```

A named variant worked. A qualified structure was misread as a variant
by the VM and C emitted undeclared receiver types for sibling structures
with the same name. Constructors behind a module qualifier were missed,
and a None-first branch could emit an integer instead of a payload.
Lowering now uses the declaration's layout, checks the kind before
adding the variant name, and uses the inferred branch payload. Explicit
self arguments no longer receive a second hidden receiver. A local
shadow still calls the value's method. Unknown associated functions
and incompatible explicit receivers produce E0310 and E0301.

All nine path cases, twelve generic receiver cases and fourteen nominal
execution cases passed. Native media ran 23/23 tests with zero reuse.
A separate VM VP8 probe previously failed on the start field. It passed
that lookup after the fix but the run stopped at the local memory cap.
No VM media parity or full qualification is claimed. Stages two and
three produced identical binaries and C in 20.87, 6.91 and 6.18 s
including the seed step. Stage two grew by 160 bytes to 1,104,616 bytes.
Generated C grew by 6,689 bytes to 2,949,521.

### Native buffer ownership and temporary views

Proof ce588863, 6b6fb492, 8f85768c, 80893a78 and 9e7455f2. Implementation
6fde8478, 7bd3f820, 0e4af9ec, a4d19afe and 2d6587ad. On arm64 macOS
27.3.1 with Rust 1.100.1, Clang 23.1.8 and Python 3.15.3, use release
seed 44fc823d as SLIME and 0f02d33e as TABLE_SEED.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/buffers/$d; done
root=target/z03/buffers
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
/usr/bin/time -l "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
for suite in buffer_lifetime native_maps owned_utf8; do
    echo "$suite"
    python3 -B "compiler/tests/$suite.py"
done
"$Z03_SLIMEC" test packages/media/src/lib.slime --json --no-record --backend native --rt compiler/rt/slime_selfhost_rt.c -o "$root/media"
"$Z03_SLIMEC" test packages/mobile_core/src/lib.slime --json --no-record
root=target/z03/buffers
clang -std=c11 -gline-tables-only -fno-omit-frame-pointer -fsanitize=address -O0 "$root/s2/slimec.c" -lm -pthread -o "$root/check-address" >"$root/address-build.log" 2>&1
python3 -B -c 'import sys; sys.path.insert(0, "compiler/tests"); from native_order_lifetime import PROGRAM; print(PROGRAM)' >"$root/cache.slime"
"$root/check-address" build "$root/cache.slime" --rt compiler/rt/slime_selfhost_rt.c -o "$root/cache"
"$root/cache"
```

The empty control balanced originally. Early returns and overwrites
left nine live allocations, the nested record test left nine, and
the vector call left three. Guards now follow buffer transfers, release
nested live elements before backing storage, and distinguish borrowed
reads from moves. Temporary receivers live through their consuming call.
Views selected in a branch use storage in the enclosing scope.
A sanitizer caught premature cleanup in a conditional text argument.
The original ordered collection compiler probe subsequently passed
under AddressSanitizer. A separate sanitized rebuild hit a local memory
cap and is not counted as passed.

Twelve lifetime cases (zero remaining allocations each), seven ordered
collection cases and five owned UTF-8 cases passed. The native media
suite passed 23/23 and mobile_core VM passed 4/4. An intermediate
compiler also passed the VM VP8 packet test at about 150 MiB observed
RSS. This does not establish full media VM coverage. Stage two and three
were byte-identical including C. Builds took 18.15, 9.22 and 9.23 s.
The final build step reported 492,896,256 bytes maximum resident size
including the C compiler. Compiler size grew from 1,104,616 to 1,306,280
bytes (+18.26%) and C from 2,949,521 to 3,871,614 bytes. This exceeds
the size gate. Tagged owner lifetimes, corpus parity and performance
qualification remain open.

Additional checks passed on a4d19afe before the final generic vector
specialization and text conversion repair. With its stage two set as
Z03_SLIMEC these cover the earlier ordered owner, table, cleanup,
storage and optional controls.

```bash
for suite in native_map_moves native_order_lifetime native_table_lifetime scoped_cleanup collection_storage native_optional_storage; do
    python3 -B "compiler/tests/$suite.py"
done
```

### Cleanup on tail loop exits

Proof 79de50fc, implementation aaae8a7c. At b11b85f9 a break from the last
loop left one String allocated. The branch case skipped both deferred prints,
whereas returning an owned value directly from the loop already worked. A
statement-only tail now has a normal scope epilogue wherever execution can
reach it. Transfers retain their existing unwind paths.

On macOS 27.3.1 arm64, LLVM Clang 23.1.8, Rust 1.100.1, Python 3.15.3.
SLIME points to the release seed built from 44fc823d, TABLE_SEED to the Rust
debug CLI at 0f02d33e.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/loops/$d; done
root=target/z03/loops
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
python3 -B compiler/tests/loop_lifetime.py
python3 -B compiler/tests/scoped_cleanup.py
```

All three lifetime cases and eleven scope cases passed in 1.06 and 2.77 s.
Builds took 16.48, 7.98 and 7.40 s. Stages two and three matched byte for byte
in C and executable form. Generated C grew from 3,871,614 to 3,879,777 bytes.
The binary stayed at 1,306,280 bytes. The earlier size miss remains open.

### Tagged owners, collection views and independent table reads

Proofs f6b83f46, 129fab4f, 1323e7f2, 5e70a231, 3e14512c, 3162d492
and c4c7c852. Changes 35d211e6, d83740f2, afbd2c28 and 9605909b.

Before the repair, six tagged-value clients leaked two to four allocations
and map reads leaked two more. A branch returning a view could double free
the allocation. The checker accepted mutations during live views, owning
transfers of view payloads and conflicting branch types. The copy, explicit
clone and scalar table controls already worked. Treating every get as a loan
also incorrectly blocked a valid retained row snapshot. The full-capacity and
retain client left four allocations live. A fresh nested arena could have been
aliased by a shallow copy.

The native backend now visits only the active fields of owned tags and moves
from guarded payload slots. Both branches of an eager default are evaluated
once in source order. Loan facts from the checker determine when a projection
must remain borrowed. Table get clones owned buffers, and removal transfers
them. Replacement, failed insertion, retaining, clearing and final scope exit
now release discarded rows. A nested table's arena cannot be duplicated by get.

On macOS 27.3.1 arm64 with Rust 1.100.1, LLVM Clang 23.1.8 and Python 3.15.3,
SLIME is the 44fc823d release seed and TABLE_SEED the 0f02d33e debug Rust
oracle. At afbd2c28, 68 focused cases passed in 13.96 s, including the negative
controls, plus 23 native media and four mobile VM tests.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/tags/$d; done
root=target/z03/tags
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
for suite in payload_loans payload_lifetime native_optional_storage wrapped_values native_map_moves native_order_lifetime native_table_lifetime native_maps owned_utf8 copy_bounds text_views; do
    echo "$suite"
    python3 -B "compiler/tests/$suite.py"
done
"$Z03_SLIMEC" test packages/media/src/lib.slime --json --no-record --backend native --rt compiler/rt/slime_selfhost_rt.c -o "$root/media"
"$Z03_SLIMEC" test packages/mobile_core/src/lib.slime --json --no-record
```

With the final table changes, run from a new shell with the same seeds.

```bash
set -e
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
for d in seed s2 s3; do mkdir -p target/z03/rows/$d; done
root=target/z03/rows
time "$SLIME" build compiler/src/main.slime --target native --release -o "$root/seed" >"$root/build.log" 2>&1
time "$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
time "$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec"
export SLIME="$TABLE_SEED"
for suite in owning_rows native_tables table_metrics native_table_lifetime payload_loans payload_lifetime buffer_lifetime; do
    echo "$suite"
    python3 -B "compiler/tests/$suite.py"
done
```

All 49 targeted cases passed in 15.48 s. The allocator traces ended at zero,
and snapshots retained the original values after mutation and clear. Both
bootstraps produced byte-identical C and binaries between stages two and three.
The second bootstrap took 17.11, 9.70 and 8.23 s. Compared with 2ebce7d2,
generated C changed from 3,879,777 to 3,962,947 bytes. Executable size grew
from 1,306,280 to 1,341,096 bytes (+2.67%), above the 1% target. Qualification
remains open. This does not certify tuple and fixed-array ownership, all loan
paths, cross-platform behavior or the full package corpus.
