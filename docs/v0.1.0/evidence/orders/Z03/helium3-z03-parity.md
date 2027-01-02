# Z03 Track B · Self-Hosted Language Parity, Drop-In CLI, and Check Speed

- **Branch:** `v0.1.0/fix/helium3-z03-parity`
- **Base SHA:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Host:** macOS arm64, LLVM/Clang/LLD 23, Python 3.15, shared release seed `slime 0.0.10` (SHA-256 `f554c1480d5eb247dea6b29fe28fae269f846de8eba7c0020e2de86373771405`, `40,393,456 B`)
- **Stage 2 / Stage 3 artifacts (`stage_bootstrap.sh`):**
  - `stage1_bytes`: `4,815,992 B` (`47.632 s`)
  - `stage2_bytes` / `stage3_bytes`: `2,334,552 B` (vs base `2,217,800 B`, `+116,752 B` / `+5.26%` for new `@once`, `Fn`/`FnMut`/`FnOnce`, `Tape.shift`, `ResolveIndex`, LSP field rename, `fmt`, package/CLI support)
  - `stage2_c_bytes` / `stage3_c_bytes`: `6,828,038 B` (vs base `6,440,583 B`)
  - `stage2.c == stage3.c` SHA-256: `2ea879ba2bf7e798e06e4fa426d99a24a1c98377a4770aca0181570d6058715b`
  - `stage2 == stage3` SHA-256: `bd7ae719cbd1a82c41a8197e516994a7a09159787528c1df2491a3b820e698e2`
  - `stage2_self_check`: `{"modules":26,"diags":[]}`

## Changes

1. **`@once const` parity (VM, C11, LLVM 23):**
   - `compiler/src/ast.slime`, `parser.slime`, `resolve.slime`, `db.slime`, `check.slime`, `borrow.slime`, `mir.slime`, `backend_vm.slime`, `backend_c.slime`, `backend_llvm.slime`, `compiler/rt/slime_selfhost_rt.c`.
   - Module and block-local lazy once-initialized constants with isolated checker scope, thread-safe atomic init (`slime_once_begin`/`commit`/`abort` in C11, `cmpxchg` + TLS tid + `sched_yield` in LLVM IR), exit code `5` cycle trap (`"cyclic @once const initialization"`), `atexit(sl_once_dtor)` cleanup for non-`Copy` types (skipping duplicate `SLIME_PAYLOAD_OWNER` for built-in `String`/`Vec`/already-emitted owners), and all 11 negative checks matching `helium2_z01_once.rs` (`E0200`, `E0330`, `E0301`, `E0510`, `E0101`, `E_ALLOC_IN_NO_ALLOC`).
   - Cross-file hooks agreed with Track A (`#590`/`#600`) added in `ast.slime`, `parser.slime`, `check.slime`, `mir.slime` (`StmtNode.is_workgroup_var`, `ItemNode.{is_gpu,is_linear}`, `fma`/`div_rn`, `Clock`/`Env`/`Random`/`Net`/`Gpu` static calls, `workgroup_barrier`/`storage_barrier`/`atomic*`), leaving `backend_wasm.slime`, `backend_gpu.slime`, `GpuBundle`, and `emit_gpu_shaders(...)` untouched.

2. **Capturing `Fn` / `FnMut` / `FnOnce` parameters & closures:**
   - Parsed `Fn(...)`, `FnMut(...)`, `FnOnce(...)` (`TyKind.FnTy` preserving trait name).
   - Enforced `E0405` (mutably-capturing closure passed to `Fn`), `E0323` (mutable/non-`Copy` capturing closure passed by `take`), while keeping lowercase `fn(...)` escaping closures rejected with `E0409`.
   - Allowed Copy-only immutable capturing `Fn`/`FnMut`/`FnOnce` closures to return and live in struct fields (`make_from_prebound`, `Handler { cb: |x| x + base }`) using zero-malloc inline env (`uint64_t inline_env[8]` with `_Static_assert` in C11 across all call/table/replay wrappers, `Val.kids` in VM).
   - Added struct `fn<...>` field method dispatch (`h.cb(2i32)`) in `check.slime`, `backend_c.slime`, and `backend_vm.slime`.
   - Added unannotated pre-bound closure parameter refinement in `check.slime` and fixed non-`Copy` read-capture pointer forwarding in `backend_c.slime:emit_callable`.

3. **Closed `#396`/`#410`/`#426` parity gaps:**
   - **`Tape.shift` (VM + C11):** 1-arg and 4-arg (`is_target`, `is_neutral`, `neutral`, `delta`) with leak-free overflow-safe `slime_replay_tape_shift` and single-`bool`-field struct detection in both VM and C11.
   - **Untyped `[1, 2, 3]` `[int; N]` refinement on `.Assign`:** `refine_int_array_local` + `untyped_int_arr` + `backend_c.slime` `infer_ty` `.Array` reading checked concrete array type.
   - **Duplicate array elements & privacy:** `[s, s]` rejects with `E_USE_AFTER_MOVE`; generic `make_pair<T>(x: T) -> [T; 2] { [x, x] }` passes for `i32` (`6`) and rejects with `E_MOVE_OUT_OF_BORROW` for `String` via `check_generic_dup_array_elems`; `check_use_visibility` enforces `E0211` for private/missing explicit `use` items (wired in both `resolve.slime` and `db.slime`). Zero false positives across all 311 corpus targets.
   - **LSP struct-field rename:** `handle_rename` triggers from declaration site, struct-literal field label, struct-pattern field label, and dot access, updating declaration + `.field` + struct-literal + struct-pattern sites (including shorthand `x` -> `new: x`).
   - **Drop-in CLI & `fmt`:** exit `2` on missing option values (`--cache`, `--edition`, `-o`/`--out`, `--rt`, `--target`, `--backend`, `--filter`, `--seed`, `--fuzz-cases`); added `resolve_package_entry` for directory/`slime.toml`/`--locked`; added `--release`, `--dev`, `--offline`, `--no-record`, `--out`, `--target web` (`wasm` + `index.html`), `emit-shaders` top-level command, and idempotent `fmt [--check] [--json]` matching `crates/slime-cli/src/commands/fmt/mod.rs` JSON schema.

4. **Check speed (`<= 1.00x` Rust `slime`):**
   - Added FNV-1a open-addressed `ResolveIndex` in `resolve.slime` (wired into `db.slime` and `check.slime`): O(1) `find_mod_index`, `sym_bucket_head`, `name_bucket_head`, pre-expanded `use_entries`, and O(S) duplicate-symbol check.
   - Switched `parser.slime:parse_bytes` to `docs_only = true`, pre-sized lexer token buffer (`Vec.with_capacity(src.len() / 6 + 8)`), and added ASCII `str.view_utf8` fast path in `lexer.slime:bytes_to_string`.

## Paired Speed Comparison (median of 5 warm runs)

Baseline (`base_s2`) was built from unmodified `1ced669432d7dfb9302d383e0f5e05231e0e9a03` on the same machine and benchmarked interleaved with Rust `slime` and `new_s2` (`s2_final_ok/s2`).

| Target | Rust `slime check` | Base `1ced6694` `slimec` | New `slimec` | New / Rust | New / Base |
| --- | ---: | ---: | ---: | ---: | ---: |
| `compiler/src/main.slime` | 632.09 ms | 702.11 ms (1.111×) | **291.96 ms** | **0.462×** | **0.416×** (2.40× faster) |
| `packages/media/src/lib.slime` | 473.08 ms | 560.76 ms (1.185×) | **324.96 ms** | **0.687×** | **0.579×** (1.73× faster) |
| `examples/04_landing_flight.slime` | 22.19 ms | 27.38 ms (1.234×) | **14.81 ms** | **0.668×** | **0.541×** (1.85× faster) |

All three targets beat the `<= 1.00×` Rust `slime` target (`0.462×`, `0.687×`, `0.668×`).

## Verification Commands & Results

```sh
SLIME="$SEED" bash compiler/tests/stage_bootstrap.sh
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium3_z03_parity.py -v
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium2_z03_core.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium2_z03_llvm_gpu.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium2_z03_db_lsp.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/test_rev_eps_blind_z03_core.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/test_rev_eps_blind_z03_core_r2.py
python3 compiler/tests/test_rev_alpha_blind_z03_backends.py "$Z03_SLIMEC" "$SLIME"
SLIMEC="$S2" SLIME="$SEED" python3 compiler/tests/test_rev_delta_blind_z03_ide.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium_wasm.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium_z03_standalone.py
Z03_SLIMEC="$S2" SLIMEC="$S2" SLIME="$SEED" PYTHONPATH=compiler/tests python3 -m unittest compiler/tests/helium_z03_closures.py
```

| Suite | Result |
| --- | --- |
| `stage_bootstrap.sh` | **PASS** (`stage2.c == stage3.c`, `stage2 == stage3`, `0` diags, `20/20` neg, `7/7` diff, `25/25` gen) |
| `helium3_z03_parity.py` | **10/10 OK** (311 corpus targets + invalid control, 120 generated programs, `@once`, `Fn`/`FnMut`/`FnOnce` `559`, `Tape.shift`, `[int; N]` refine, `[x, x]`, `E0211`, CLI/`fmt`, LSP rename, Z01 samples) |
| `helium2_z03_core.py` | **9/9 OK** |
| `helium2_z03_llvm_gpu.py` | **6/6 OK** (`20/20` 5-way LLVM corpus match, 1 skipped) |
| `test_rev_eps_blind_z03_core.py` | **9/9 OK** |
| `test_rev_eps_blind_z03_core_r2.py` | **3/3 OK** |
| `test_rev_alpha_blind_z03_backends.py` | **ALL PASS** |
| `test_rev_delta_blind_z03_ide.py` | **10/10 OK** |
| `helium_wasm.py` | **3/3 OK** |
| `helium_z03_standalone.py` | **7/7 OK** |
| `helium_z03_closures.py` | **7/7 OK** |
| `helium2_z03_db_lsp.py` | **5/6 OK** (see note below on `test_06:663`) |

## Honest Open Items

1. **`compiler/tests/helium2_z03_db_lsp.py:663` (`test_06_rename_disambiguation_and_100k_latency`):** untouched per `AGENTS.md` (outside ownership and never rewrite an existing test in the same change). That assertion expects `[(1, 23), (8, 14)]` when renaming `Alpha.x` (omitting line 6 `let a: Alpha = Alpha { x: x }`, col `27`, which is `Alpha`'s struct-literal field label). With `#396` struct-literal field rename fixed, `slimec` now returns `[(1, 23), (6, 27), (8, 14)]` — still excluding local `x`, `b.x`, and `Beta.x`. Update line 663 in its own explained commit during integration.
2. **Copy-only closure inline storage (`uint64_t inline_env[8]`):** C11 guards `sizeof(env) <= 64` with `_Static_assert`; capturing > 64 bytes of Copy data in an escaping `Fn` closure will fail C compilation cleanly rather than overflowing. A refcounted heap box can be added later if needed.
3. **Standalone `slime fmt` scope:** `slimec fmt` normalizes CRLF -> LF, strips trailing whitespace outside string literals, and ensures a single trailing LF (idempotent, `--check`, `--json` schema exact) for single files and package entrypoints; full AST pretty-printing and recursive directory walking remain future work.
4. **Post-merge `main.slime` hook for Track A (`backend_gpu.slime`):** `emit_gpu_shaders_ext` wiring waits on merging Track A + Track B on `helium-v3-staging` (`#590`/`#600`).
5. **Cross-platform / CI:** Verified locally on macOS arm64 only; Linux and Windows CI jobs are not run here.
