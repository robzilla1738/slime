# Helium Wave 2B — `crates/slime-llvm/` (`helium2-wave2b-llvm`)

- **Branch:** `v0.1.0/fix/helium2-wave2b-llvm`
- **Base SHA:** `0b3658dde9ca910b6639f68851161229f3941d93` (`origin/v0.1.0/fix/helium-v2-staging`)
- **Ownership:** `crates/slime-llvm/` and `docs/v0.1.0/evidence/orders/Q10/helium2-wave2b-llvm.md` only (zero edits to `Cargo.lock`, `runtime/`, `compiler/`, `packages/`, or other crates; zero new external dependencies).
- **Machine / tools:** Apple M5 Max (`arm64`), macOS `27.3.1` (`26C91`), Darwin `27.3.0`, `rustc 1.100.1`, `cargo 1.100.1`, Homebrew `clang 23.1.8`, LLVM `23.1.8`, `Python 3.15.3`.

## Deliverables (all 7 proven failing first on `0b3658dd`, then fixed at root cause)

1. **P1 · V03 (`crates/slime-llvm/src/ops/module.rs`):**
   - Wired `default_tiers_for_triple`, `emit_multiversion_lanes_with_ctor(..., false)`, and `emit_combined_global_ctors` into normal module emission for every entry in `m.lanes_metadata` (allocating fresh attribute group IDs after `attr_group_ir`, deduplicating declarations, exporting `_dispatch`/`_resolve`/`_select_with_mask`/`_selected_tier`).
   - Verified live on Apple Silicon host CPU: startup constructor selects tier `4` (NEON), `select_with_mask(0)` returns `0`, `dispatch` rejects null pointers with `0`, and matches `scalar` bit-for-bit on 19 elements.

2. **P1 · D09 (`crates/slime-llvm/src/runtime/{buffer.rs,columns.rs,tables/type_helpers.rs}`, `limits/mod.rs`, `calls/function.rs`):**
   - Added a frameless fast path to `__slime_tbl{id}_insert` (for `size <= 16`, including narrowed `Vec<u8>`) and `__slime_col{etid}_push` (for `<= 4` non-zero columns), checking `len + 1` overflow before loading `cap` and tail-calling a `cold noinline` `_insert_slow` / `_push_slow` helper.
   - **Root-cause measurement discovery (Apple M5 Max):**
     - An initial `icmp ult %len, %cap` fast path that loaded `len` and `cap` in the same block caused LLVM AArch64 to emit `ldp w1, w8, [x0, #0x8]`, triggering a ~4 ms / 4M-push store-to-load forwarding (STLF) stall after `str w, [x0, #0x8]` (`png-decode-repeat`: `+19.38%` slower, `jpeg-decode-repeat`: `+27.32%` slower; isolated C microbenchmark: `ldp = 7.00 ms` vs two `ldr`s `= 1.96 ms`).
     - Inlining the write body unconditionally for wide struct elements (`tbl46`, `tbl75`, `tbl15`) also inflated `media_cli` raw size (`+47,632 B` v1 / `+385,808 B` v2).
     - Separating the `len` and `cap` loads across the `u32` overflow check (`adds` + `b.hs`) produced frameless two-`ldr` AArch64 code on `tbl0_insert` with zero STLF stall, while keeping compact `reserve + write_at` for `size > 16` buffers and `> 4`-column structs eliminated the bloat.
   - Added `is_call_free_leaf(f)` in `limits/mod.rs` (strict allowlist of call-free `Statement` variants, no `Terminator::Call`, `intrinsic.is_none()`, `call_cleanup.is_empty()`). Call-free leaves still load and check `@__slime_depth` / `%__slime_task_depth < DEFAULT_MAX_CALL_DEPTH` and trap `OutOfMemory`, while skipping TLS depth increment/restore stores. Existing `c03_limits_parity` (`entry_rec_leaf_exact_depth_509_ok_and_510_traps_in_leaf_on_vm_and_llvm`) and `c03_limits_proof_first` remain 100% green.

3. **P1 · T07 / X03 (`crates/slime-llvm/src/debug.rs`):**
   - Replaced the hard `missing debug source for {}` error when a function's span file is absent from `SourceMap` (packages/stdlib/generated units) with a deterministic fallback to `default_file` at line `0` (and aligned `self.function`, lexical-scope filtering, and `declare_locals`).
   - Added `di_map_type`, `di_set_type`, and `di_task_type` builders with structural detection (`is_slot_buffer_ty`) for `Map` (`entries`/`slots` 2-tuple and `values`/`slots`/`keys` 3-tuple) and `Set` (`keys`/`slots` 2-tuple) plus nominal `*Map`/`*Set`/`Task`/`Task<*>` routing.
   - Extended `parse_local_store` via bracket-aware `split_ty_val` to emit `@llvm.dbg.value` for `%struct.*`, `%enum.*`, `%slime.*`, `{...}`, and `[...]` (skipping `undef`, `poison`, and inline `{`/`[` constant literals).
   - Verified with `clang -O2/-O0 -gdwarf-4`, `llvm-dwarfdump --verify` (`No errors.`), `llvm-dwarfdump --debug-info`, and a full `--release --debug` build of `packages/media/tests/cli` (`media_cli.dSYM` generated, `llvm-dwarfdump --verify`: `No errors.`).

4. **P1 · V04 (`crates/slime-llvm/src/profile/{pgo.rs,recording.rs}`):**
   - Stopped treating `""` and `"local"` as silent wildcards in `triples_compatible`, `validate_profile_for_target`, `merge_profiles`, `extract_slmrun02` (for explicit `target_triple`), and `extract_slmrun01`; added `pa.0 != "unknown" && !pa.1.is_empty()` guard so malformed strings cannot match.
   - Legacy `SLMRUN02` recordings omitting `target_triple` fall back only to a concrete `default_target_triple`.
   - Verified live by compiling and executing `runtime/slime-rt-record/slime_runtime_record.c` + `slime_record.c` (`-std=c11 -O2 -Wall -Wextra -Werror`) with a TOML `flight_history` policy: emits `SLMRNG01` with first record tag `4` (`REC_TAG_META`), kind `0`, exact payload `{"target_triple":"aarch64-apple-darwin"}`, accepted by `validate_profile_for_target` for `arm64-apple-darwin` and rejected for `x86_64-pc-linux-gnu`.

5. **P1 · V02 (`crates/slime-llvm/src/{emit.rs,calls/function.rs,ops/{arith.rs,emitter.rs,place.rs,stmt.rs,table_gen.rs}}`):**
   - Tracked `canonical_float_regs` and block-local `canonical_float_locals` on `FnEmitter` (cleared at every `bb{N}:` entry and on mutable borrow).
   - Marked canonical only for finite/±0/±∞/canonical-qNaN constants, `int_to_float` casts (`sitofp`/`uitofp`), `emit_canon_nan_arith` / `emit_canon_nan_bits` outputs, and plain-local loads from `canonical_float_locals`.
   - Elided redundant `fcmp uno` / `select` canonicalization in `store_place` only when `is_canonical_float_value(val, ty)` holds; non-canonical sources (sNaN bitcasts, `-qNaN`, `FNeg`, `F32ToF64`/`F64ToF32`, parameters, `defer_canon_nan` arithmetic) remain canonicalized bit-for-bit.

6. **P1 · W03 (`crates/slime-llvm/src/runtime/conc/fork_gpu.rs`, `driver.rs`):**
   - Wired G08 in-process `libslime_gpu_metal.{dylib,so}` dispatch via `dlopen(RTLD_NOW)` / `dlsym` / `dlclose` (exact 88-byte `SlimeGpuInprocDispatch` layout, `ncaps <= 26`, `wg == 0` guard, 8 G08 symbols, `backend=metal-inproc` trace, `shutdown()` + `dlclose()` on both success and post-init error).
   - Resolution order: `SLIME_GPU_METAL_LIB` -> adjacent `libslime_gpu_metal.{dylib,so}` beside `SLIME_GPU_METAL` (post-init errors fail closed in both explicit and adjacent paths) -> stdio RPC `SLIME_GPU_METAL` -> Vulkan/D3D12 runtime detection (`SLIME_GPU_VULKAN{,_LIB}`, `SLIME_GPU_D3D12{,_LIB}`), reporting honest MSL-only `SPIR-V/HLSL payload required` error in `SLIME_FORKS_GPU=1` force mode and CPU fallback `0` in auto mode.
   - Added `-ldl` linking on non-Apple POSIX targets when `ir_syms.contains("dlopen")`.
   - Verified live on Apple M5 Max Metal 4 (explicit `SLIME_GPU_METAL_LIB`, adjacent auto-discovery, stdio RPC fallback, and Vulkan force-mode diagnostic).

7. **P1 · W01 (`crates/slime-llvm/src/profile/mcr.rs`):**
   - Added `uint32_t trusted_sym_id` parameter to `__slime_mcr_record_fields` forwarded as `trusted_sym_id & 0xffffu` to `slime_mcr_record` (keeping `0u` for `slime_tasks.h` runtime primitives).
   - Added mutex-guarded `__slime_mcr_register_trusted_sym(const char*)` (1-based IDs `1..=65535`, deduplicated, rejecting NULL/empty/`\n`/`\r`/overflow) and `__slime_mcr_record_trusted(...)`.
   - Added forward declaration of `slime_mcr_write_file` and atomic emission of plain UTF-8 newline-delimited `<SLIME_MCR_OUT>.syms` only when non-empty (matching the contract agreed with `wave2b-cli-cluster`).
   - Verified live with `clang -std=c11 -O2 -Wall -Wextra -Werror` emitting `SLMMCRR1` (`trusted_sym_id == 2`) plus `out.mcr.syms`.

## Commands & Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$(pwd)/../../targets/helium2-wave2b-llvm"

cargo clippy --locked --offline -p slime-llvm --all-targets -- -D warnings
# PASS: 0 warnings, 0 errors

cargo test --locked --offline -p slime-llvm --test helium2_wave2b_llvm -- --test-threads=1
# Before fixes (0b3658dd): 0 passed; 7 failed
# After fixes:             7 passed; 0 failed

cargo test --locked --offline -p slime-llvm --lib
# 39 passed; 0 failed

cargo test --locked --offline -p slime-llvm \
  --test b01_driver_symbol_selection --test b01_review_driver_adversarial \
  --test c03_limits_parity --test c03_limits_proof_first \
  --test c03_review_llvm_adversarial --test c03_wasm_fix_adversarial \
  --test c03_wasm_stack_units --test c7_review_nan_branch \
  --test c7_review_record_target --test c7_tuple_nan \
  --test codegen_opt --test dense_buffer_layout --test differential \
  --test g07_canon_nan_call_dst --test g07_review_adversarial \
  --test l11_alloc_and_zst --test l11_review_alloc_adversarial \
  --test t07_dwarf_composites --test t07_pr198_review_adversarial \
  --test t07_w1d_dbg_value --test t14_native_record_link \
  --test v02_pra_review_adversarial --test v02_proved_facts \
  --test v02_review_adversarial --test v03_review_simd_adversarial \
  --test v03_win64_unwind --test v04_pgo --test v04_review_adversarial \
  -- --test-threads=1
# Final run after buffer.rs/columns.rs v3 update:
#   codegen_opt 12/12, dense_buffer_layout 1/1, helium2_wave2b_llvm 7/7,
#   c03_limits_parity 6/6, c03_limits_proof_first 5/5,
#   l11_alloc_and_zst 6/6, l11_review_alloc_adversarial 3/3
# Prior run on identical code outside buffer.rs/columns.rs v3:
#   all 26 listed suites passed (0 failures)
```

## Paired Size & Timing Comparison (`0b3658dd` vs HEAD, same Apple M5 Max)

Deterministic fixtures generated via `ffmpeg`: `test_1024.png` (120 KiB, 1024×1024 RGBA), `test_1024.jpg` (63 KiB, 1024×1024 `-q:v 2`), `test_20s.opus` (211 KiB, 20 s 48 kHz mono/sine). `packages/media/tests/cli` built `--release --offline` with both `0b3658dd` and HEAD release `slime-cli`; lockfile changes were immediately reverted with `git checkout -- packages/media/tests/cli/slime.lock`. 7 interleaved pairs after 1 warmup:

| Metric | Base (`0b3658dd`) | HEAD (final) | Delta |
| --- | ---: | ---: | ---: |
| `slime` release binary | `39,957,312 B` | `40,201,728 B` | `+244,416 B` (`+0.61%`) |
| `media_cli` release binary (raw) | `4,553,272 B` | `4,554,440 B` | `+1,168 B` (`+0.03%`) |
| `media_cli` release binary (code) | `3,538,572 B` | `3,539,660 B` | `+1,088 B` (`+0.03%`) |
| `png-decode-repeat 20x 1024x1024` | `391.75 ms` | `253.24 ms` | **`-35.36%`** (1.55× faster) |
| `jpeg-decode-repeat 40x 1024x1024` | `605.71 ms` | `327.94 ms` | **`-45.86%`** (1.85× faster) |
| `opus-decode 20s 48kHz` | `263.29 ms` | `255.82 ms` | **`-2.84%`** (byte-exact PCM) |

Output parity: PNG (`OK bytes=20971520`), JPEG (`OK bytes=41943040`), and Opus (`cmp opus_base.pcm opus_head_v3.pcm` -> `OPUS_PCM_BYTE_EXACT_V3=true`).

Interim iterations recorded for transparency:
- v1 (`ldp` STLF stall + unconditional inline): `media_cli` `4,600,904 B` (`+1.05%`), PNG `464.23 ms` (`+19.38%`), JPEG `778.98 ms` (`+27.32%`), Opus `274.06 ms` (`-3.03%`).
- v2 (separate `ldr` + `cold noinline` slow helper without size cap): `media_cli` `4,939,080 B` (`+8.47%`), PNG `244.74 ms` (`-36.40%`), JPEG `330.28 ms` (`-46.70%`), Opus `275.70 ms` (`-1.18%`).
- v3 (final, `size <= 16` / `nonzero_cols <= 4` cap): `+0.03%` size and full speedup retained.

```sh
# T07 --release --debug smoke check on packages/media/tests/cli
slime build packages/media/tests/cli --release --debug --offline -o <scratch>/media_cli_head_dbg
llvm-dwarfdump --verify <scratch>/media_cli_head_dbg/media_cli
# Output: raw 3,734,328 B, sidecars 181,377,055 B (.dSYM), "No errors."
```

## Remaining Open Items

- **x86-64 / Linux / Windows runtime verification:** V03 CPUID dispatch, W03 `-ldl` linking, Vulkan/D3D12 live dispatch, and platform-specific `dlopen` behavior were verified on macOS `arm64` (Apple M5 Max) only; non-Apple targets require hosted/hardware verification.
- **W03 non-Metal GPU payload:** `ForkGpuKernel` (`crates/slime-mir/src/ops/module.rs`, outside this slice's ownership) embeds `msl_source`/`msl_entry` only. Vulkan/D3D12 paths honestly report `SPIR-V/HLSL payload required` in forced mode rather than submitting MSL to non-Metal runtimes.
- **T07 LLVM 23 `-O2` whole-aggregate `dbg.value`:** Whole-aggregate `call void @llvm.dbg.value(metadata %struct.S0 %v, ...)` verifies cleanly under `llvm-dwarfdump --verify` and preserves `DW_TAG_variable` + `DW_AT_type`, but LLVM SelectionDAG drops `DW_AT_location` on whole-aggregate `dbg.value` at `-O2` (and drops unused formal params at `-O2`). Full field-level `-O2` locations require SROA/fragment `DW_OP_LLVM_fragment` splitting in a follow-up.
- **W01 cross-crate pairing:** Runtime primitives from `slime_tasks.h` still pass `trusted_sym_id = 0` (the C header has no `trusted_sym_id` field, outside this slice's ownership). End-to-end replay pairing of emitted `<SLIME_MCR_OUT>.syms` with `slime-replay` (`origin/v0.1.0/fix/helium2-wave2b-cli-cluster`) awaits staging merge of both branches.
- **Full `tools/ci.sh` / `slime-wasm`:** Only `crates/slime-llvm/` tests and `slime-cli` release builds were run for this slice; full workspace gate runs at staging/integration.
