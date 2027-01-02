# Q10 Provisional & Perf Closures (`helium-prov-perf`)

- **Author:** `helium-prov-perf`
- **Branch:** `v0.1.0/fix/helium-prov-perf` (pushed for independent review; not merged)
- **Base:** `ff3f0ad0` (`origin/v0.1.0/fix/jan-progress`)
- **Machine:** macOS ARM64 (`Darwin 27.3.0 arm64`, Apple Silicon / Metal 4)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `LLD 23.1.8`, `Python 3.15.3`
- **Scope:** strictly disjoint paths (`crates/slime-mir/src/trusted/inventory.tsv.gz`, `crates/slime-llvm/src/facts/target.rs`, `crates/slime-gpu/src/`, `crates/slime-gpu/tests/g12_mps_gemm.rs`, `packages/tensor/src/gpu.slime`, `crates/slime-cranelift/src/tiered.rs`, `crates/slime-cranelift/tests/b04_inline_args.rs`, `crates/slime-vm/src/patterns/places.rs`, `crates/slime-vm/tests/c7_vm_place_write_parity.rs`, `crates/slime-cli/src/commands/run/mod.rs`, `crates/slime-cli/tests/t02_default_record_main.rs`). Zero edits to `runtime/slime-rt-gpu/`, `crates/slime-mir/src/autodiff/`, `crates/slime-cranelift/src/conc/`, `crates/slime-lower/src/conc/`, `crates/slime-net/`, `crates/slime-interop/`, `crates/slime-migrate/`, `crates/slime-port/`, `std/`, `packages/media/`, `compiler/`, or `runtime/contracts/`.

## Atomic Commits

| Commit | Item | Summary |
| --- | --- | --- |
| `a851b188` | **C01** | Regenerate `crates/slime-mir/src/trusted/inventory.tsv.gz` with Python `gzip.GzipFile(..., filename="", mtime=0, compresslevel=9)` (`35,849 B -> 35,536 B`, `-313 B`). Uncompressed payload was already byte-identical (`457,570 B`, CRC32 `ae2b6ba5`, ISIZE `62fb0600`); byte 8 (`XFL`) was `0x00` instead of `0x02`. `FULL_RUNTIME_RATCHET_LINES = 46_397` and all 710 contracts unchanged. |
| `dd975fa1` | **P08** | Confirm all 27 enabled targets in `canonical_datalayout` already delegate to `targets::lookup_target` at `ff3f0ad0` (superseding the stale P08 evidence note), fill the 3 bare Tier 3 triples accepted by Clang 23 (`riscv32-unknown-elf`, `armv7-unknown-unknown-eabi`, `thumbv7em-unknown-eabi`), and add unit tests covering `freebsd`, `android`, `riscv32`, `armv7`, `thumb`, `wasm64`, and `validate_link_mode`. |
| `18e10679` | **G12** | Add zero-`unsafe`, zero-new-dependency `crates/slime-gpu/src/mps_gemm.rs` (`MPSMatrixMultiplication` helper invoked over stdio on macOS, `f64`-accumulated CPU oracle matching `packages/tensor/src/ops.slime::gemm_f32`, fail-closed `GemmProvider::Mps`, honest `GemmProviderUsed::CpuFallback` for `Auto` off macOS), re-export from `crates/slime-gpu/src/lib.rs`, wire `gemm_f32_tile_epilogue` and `gemm_f32_provider_request_valid` in `packages/tensor/src/gpu.slime`, and add `crates/slime-gpu/tests/g12_mps_gemm.rs`. |
| `b31fa28a` | **B04 / PR #450** | Cherry-pick ONLY the stack-inline `[0u64; 8]` arg-buffer hunk from `30790ee6` into `TieredSession::run_jit_call_isolated` (`crates/slime-cranelift/src/tiered.rs`), preserving `BufferCopies`/`HeapBytes`/`HeapAllocs`/`alloc_bytes`/`buffer_copies` and `ret_buf` allocation. Add `crates/slime-cranelift/tests/b04_inline_args.rs` covering `0`, `1`, `8`, `9`, `12` direct args and `8`/`10` mixed aggregate+direct args against the VM oracle. **Supersedes PR `#450` once merged.** |
| `62f5e40f` | **VM / PR #455** | Cherry-pick the untraced whole-local store fast path (`overwrite_local`) from `a3474c46` into `crates/slime-vm/src/patterns/places.rs`, leaving `push_step`/`StaticBytes`/`ColumnSlice` untouched. Add `crates/slime-vm/tests/c7_vm_place_write_parity.rs` verifying traced vs untraced parity across plain locals, temporaries, aggregate overwrites, and projected field stores. **Supersedes PR `#455` once merged.** |
| `d78be2d7` | **T02** | Enable default-on `RecordMode::Failed` for arbitrary effectful `main()` in `crates/slime-cli/src/commands/run/mod.rs` (removing `&& has_service_handler` from default selection, routing default-on non-service `main()` traps and non-zero `i32` exits through `save_crash_slimerun` SLMRUN01 instead of failing with `E_INCONCLUSIVE_UNSUPPORTED_EFFECT`). Preserves `--no-record`, `show_record_fields = record_mode_opt.is_some()` (zero JSON drift), zero recording/overhead for pure `main()` and succeeding effectful `main()`, and existing explicit `--record` service-ABI validation. Add `crates/slime-cli/tests/t02_default_record_main.rs`. |

## Exact Verification Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="/Users/rcourson/Documents/Vibe/slime/.slime-local/targets/helium-prov-perf"

python3 -B runtime/contracts/check_contracts.py
cargo test --locked --offline -p slime-llvm --lib facts::target::tests
cargo test --locked --offline -p slime-llvm --test p08_targets
cargo test --locked --offline -p slime-gpu --test g12_mps_gemm
cargo test --locked --offline -p slime-cranelift --test b04_inline_args --test z02_heap_bytes --test b04_dev_engine --test b04_review_tiered_adversarial
cargo test --locked --offline -p slime-vm --test c7_vm_place_write_parity --test c7_vm_place_read --test c15_index_read --test vm_tests --test x10_closure_regressions --test task_identity
cargo test --locked --offline -p slime-cli --test t02_default_record_main --test t02_review_aspen_default_record_adversarial --test b04_run_handoff --test w1b_review_spruce_adversarial --test v007_proof_matrix_e2e --test c01_trusted_fence --test cli_review_redwood --test ticket24_cross_compile
cargo test --locked --offline -p slime-cli --bin slime commands::run::tests
cargo build --locked --offline -p slime-cli
"$CARGO_TARGET_DIR/debug/slime" check packages/tensor
"$CARGO_TARGET_DIR/debug/slime" test packages/tensor/tests --backend vm
"$CARGO_TARGET_DIR/debug/slime" test packages/tensor/tests --backend jit
"$CARGO_TARGET_DIR/debug/slime" build packages/tensor/src/gpu.slime --lib --target web --emit-shaders --emit-compute --out "$TMPD/gpu_web"
"$CARGO_TARGET_DIR/debug/slime" build "$TMPD/hello.slime" --target native --link dynamic --out "$TMPD/dyn"
"$CARGO_TARGET_DIR/debug/slime" build "$TMPD/hello.slime" --target native --link static --out "$TMPD/stat"
cargo clippy --locked --offline --no-deps -p slime-mir -p slime-llvm -p slime-gpu -p slime-cranelift -p slime-vm -p slime-cli --all-targets -- -D warnings
git diff --check
```

## Observed Results (Before -> After)

- **C01 (`check_contracts.py`):**
  - Before (`ff3f0ad0`): `FAIL: compressed trusted inventory stale: crates/slime-mir/src/trusted/inventory.tsv.gz` (exit 1).
  - After (`a851b188`): `contracts OK: 710 exported functions across 11 services; slime-rt-c 4151 / 8000 lines; ownership/errors/threads complete; C declarations compile; amalgamations, Slime binding, inventory and wrappers fresh` (exit 0).
- **P08 (`slime-llvm` & `--link`):**
  - `clang -target <triple> -S -emit-llvm` verified LLVM 23 data layouts for `freebsd`, `android`, `riscv32`, `armv7`, `thumb`, `wasm64` (incl. `riscv32-unknown-elf`, `armv7-unknown-unknown-eabi`, `thumbv7em-unknown-eabi` which previously returned `None` from `canonical_datalayout`).
  - `facts::target::tests::canonical_datalayout_covers_tier2_tier3_and_bare_triples`: **1 passed; 0 failed**.
  - `p08_targets`: **5 passed; 0 failed**.
  - `slime build --link dynamic` on `arm64-apple-darwin`: exit 0; `--link static`: exit non-zero with `[P08_STATIC_LINK_UNSUPPORTED] target arm64-apple-darwin: platform does not support fully static libc executables`.
- **G12 (`slime-gpu` & `packages/tensor/src/gpu.slime`):**
  - `g12_mps_gemm::g12_gemm_f32_provider_parity_and_contracts`: **1 passed; 0 failed** (live Apple Metal 4 `MPSMatrixMultiplication` vs `f64`-accumulated CPU oracle across `tiny_1x1x1`, `odd_sliced_nn`, `trans_tn`, `trans_nt`, `trans_tt`, `square_256`, `empty_k`, padding preservation, invalid-stride rejection, and explicit `Cpu` route; `max_abs <= 1e-4`, `l2_rel <= 1e-5`).
  - `slime check packages/tensor`: `ok: package tensor (1 package(s) checked, 0 errors)`.
  - `slime test packages/tensor/tests --backend vm`: **6 passed; 0 failed** (`100.28 ms`).
  - `slime test packages/tensor/tests --backend jit`: **6 passed; 0 failed** (`3746.77 ms; compile 3668.67 ms, run 1.70 ms`).
  - `slime build packages/tensor/src/gpu.slime --lib --target web --emit-shaders --emit-compute`: **18 artifacts**, `gpu.wasm` **`8,786 B` raw / `5,471 B` gzip** (`6,653 B` code; up from `8,063 B` raw / `5,180 B` gzip prior baseline, well below A15's `35,000 B` raw ceiling).
- **B04 / PR #450 (`slime-cranelift`):**
  - `b04_inline_args`: **1 passed; 0 failed** (`0.03s`).
  - `b04_dev_engine`: **7 passed; 0 failed** (`18.49s`).
  - `b04_review_tiered_adversarial`: **7 passed; 0 failed** (`0.06s`).
  - `z02_heap_bytes`: **5 passed; 0 failed** (`0.04s`).
- **VM / PR #455 (`slime-vm`):**
  - `c7_vm_place_write_parity`: **1 passed; 0 failed**.
  - `c7_vm_place_read`: **2 passed; 0 failed**; `c15_index_read`: **2 passed; 0 failed**; `vm_tests`: **5 passed; 0 failed**; `x10_closure_regressions`: **3 passed; 0 failed**; `task_identity`: **1 passed; 0 failed**.
- **T02 (`slime-cli`):**
  - `commands::run::tests`: **2 passed; 0 failed**.
  - `t02_default_record_main`: **1 passed; 0 failed** (`0.19s`).
  - `t02_review_aspen_default_record_adversarial`: **1 passed; 0 failed** (`3.85s`).
  - `b04_run_handoff`: **2 passed; 0 failed** (`9.74s`).
  - `w1b_review_spruce_adversarial`: **3 passed; 0 failed** (`0.68s`).
  - `v007_proof_matrix_e2e`: **1 passed; 0 failed** (`2.61s`).
  - `c01_trusted_fence`: **4 passed; 0 failed** (`16.16s`).
  - `cli_review_redwood`: **2 passed; 0 failed** (`13.51s`).
  - `ticket24_cross_compile`: **6 passed; 0 failed** (`2.97s`).
- **Strict Clippy & Hygiene:**
  - `cargo clippy --locked --offline --no-deps -p slime-mir -p slime-llvm -p slime-gpu -p slime-cranelift -p slime-vm -p slime-cli --all-targets -- -D warnings`: **exit 0** (0 warnings, 0 errors).
  - `git diff --check`: **exit 0**.

## Size & Performance Notes

- `crates/slime-mir/src/trusted/inventory.tsv.gz`: `35,849 B` -> `35,536 B` (`-313 B`).
- `packages/tensor/src/gpu.slime` web build `gpu.wasm`: `8,063 B` -> `8,786 B` raw (`+723 B`, `5,471 B` gzip; 25.1% of the 35,000 B A15 ceiling).
- Release `slime` binary size and quiet-host timing guard (`ci_perf_guard.py`) were not measured in this dev-profile pass.

## Still Open / Out of Scope

- Non-Apple OS execution of `slime-gpu::mps_gemm` (`GemmProvider::Auto` honest CPU fallback and `GemmProvider::Mps` fail-closed `Unsupported`) is compile-gated via `#[cfg(not(target_os = "macos"))]` and awaits Linux/Windows CI verification.
- `mps_gemm` spawns a lazily compiled Objective-C ARC helper binary in `temp_dir()/slime_mps_gemm/` rather than extending `runtime/slime-rt-gpu/` (out of scope for this branch).
- `TieredSession::run_jit_call_isolated` intentionally keeps `ret_buf` heap/guard allocation (only the `[0u64; 8]` arg-buffer hunk from `30790ee6` was cherry-picked), and `run_jit_call_synced` was left unchanged.
- Default-on `RecordMode::Failed` for non-service `main()` writes SLMRUN01 via `save_crash_slimerun` with `observed: None` (zero happy-path VM tracing overhead); full VM event traces remain opt-in via `--save-run` / `--record-clock`.
- Note on `slime-mir --lib trusted`: 0 unit tests matched filter `trusted` (the trusted-fence coverage ran via `slime-cli --test c01_trusted_fence` 4/4 and `check_contracts.py`).
- Full `tools/ci.sh` and quiet-host `ci_perf_guard.py` remain for integration stabilization.
