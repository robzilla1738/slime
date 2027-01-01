# T05 Evidence — Replay accelerated work honestly

- **Order:** `T05` (*Replay accelerated work honestly*)
- **Agent:** `helium-y03`
- **Branch:** `v0.1.0/work/T05-replay-accelerated-work-honestly` (base `v0.1.0/integration`, starting at `bfe09a4c`)
- **Machine:** macOS `27.3.1` (`BuildVersion 26C91`), `arm64`, Apple M5 Max (`arch=apple9`, `INTEGRATED_GPU`, `Metal 4`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, Node `v26.15.1`, Python `3.15.3`.
- **Runtime C edits:** None (`runtime/` untouched; zero new Cargo dependencies; zero `unsafe` code added).

## Summary of Changes

1. **`crates/slime-gpu/src/device_replay.rs` (exported via `crates/slime-gpu/src/lib.rs`):**
   - Canonical, integrity-checked `SLMDEVR1` (`schema_version: 1`) JSON envelope sealed with FIPS 180-4 SHA-256 (`crate::hash::sha256_hex`), parsed strictly fail-closed (rejects duplicate keys, trailing garbage, negative/float integers in unsigned fields, nesting > 32, mismatched SHA-256, unknown enum variants, host paths).
   - Records `graph_name`/`graph_sha256`, `build_id`, `backend` (`kind`, `device_name`, `vendor`, `vendor_id`, `device_id`, `architecture`, `driver_version`, `device_class`, `device_fingerprint`), `precision` (`exact_portable` | `exact_chip_native` | `exact_chip_native_guarded` | `within_ulps`, `max_ulps`, `math_mode`, `shader_sha256`, `fma_contract`, `ftz_risk`, `proof_sha256`), `shape` (direct/indirect, `workgroup_size`, `logical_dims`, `total_lanes`, `odd_tile_tail`), `plan` (stages, resident buffers, normal readback bytes & sync points), `inputs` (`Inline` hex+sha256 and `Regenerator` generator_id/seed/params/byte_len/sha256 verified on `materialize`), `fence_outcomes` (`Completed` | `Cancelled` | `DeviceLost` | `Faulted` with `gpu_ns` and `sync_barrier_inserted`), `checkpoints`, and `capture_overhead`.
   - Enforces structural invariants: unique input names, unique `(queue_id, fence_value)` fence entries, unique `(stage_index, label)` checkpoints, exact `CaptureOverhead` arithmetic, zero extra capture overhead when `capture_enabled == false`, and `normal_readback_bytes == 0` / `restored_readback_bytes == Some(0)` / `restored_sync_points == Some(normal_sync_points)` when `no_readback_restored == true`.
   - **Strictly separated modes (`verify_device_replay`):**
     - `ReplayMode::ExactDeviceReplay`
     - `ReplayMode::ScalarSemantic`
     - `ReplayMode::ToleranceBased { max_ulps, max_abs_err }` (ordered IEEE-754 binary32 ULP distance handling `-0.0 == +0.0`, NaN unordered, Inf sign checks)
   - **Honesty guard:** `CertificationTarget::DeviceTiming` and `CertificationTarget::DriverFault` always return `ReplayVerdict::Inconclusive` (with `certifies_device_timing: false`, `certifies_driver_fault: false`) when either backend is `CpuOracle` / non-physical or when mode is not `ExactDeviceReplay`.
   - **`slice_first_divergence`:** walks ordered checkpoints and returns the earliest divergent stage, global lane, tile index, lane-in-tile, `is_odd_tile_tail`, minimal tile `repro_window_lanes`, exact 32-bit hex words, ULP distance, absolute error, and input references.
   - **`run_capture_and_restore_no_readback`:** executes three real phases against `GpuExecutionSession` (baseline resident no-readback -> explicit diagnostic capture with per-stage fence waits & readback -> restored resident no-readback).
2. **`crates/slime-gpu/src/backend.rs` and `crates/slime-gpu/src/resources/mod.rs`:**
   - Added `GpuExecutionSession::cancel_submission` and exposed `pub(crate) GpuResourceTracker::is_fence_abandoned_exact`.
   - `poll_readback` and `wait_readback` check `is_fence_abandoned_exact` before calling driver fence wait/readback, returning `GpuErrorKind::AbandonedGeneration` immediately and removing the pending ticket.
3. **`crates/slime-cli/src/portable_case/device_case.rs` and `crates/slime-cli/src/portable_case.rs`:**
   - Wired offline `SLMDEVR1` inspection into `slime open` / `inspect_json` (validates envelope SHA-256 and invariants, prints honesty flags `is_real_gpu`, `can_certify_device_timing`, `can_certify_driver_fault`, odd-tile tail, capture overhead, and restoration state).
4. **`apps/dispatch/compute/device-replay-check.mjs`:**
   - Standalone offline Node verifier for `SLMDEVR1` envelopes with two built-in mutation negative controls (tampered restored readback and tampered payload SHA-256).
5. **Tests:**
   - `crates/slime-gpu/tests/t05_device_replay.rs` (5 tests incl. live Apple M5 Max Metal 4 3-phase odd-tile capture/restore)
   - `crates/slime-cli/tests/t05_device_case.rs` (`slime open --json` on CPU oracle, real GPU, and tampered `SLMDEVR1`)

## Before (Baseline at `bfe09a4c`)

- `crates/slime-gpu` had no `SLMDEVR1` replay schema, no odd-tile `slice_first_divergence`, no `CaptureOverhead` 3-phase capture-and-restore helper, and no `GpuExecutionSession::cancel_submission` wrapper.
- `GpuExecutionSession::wait_readback` / `poll_readback` called `driver.wait_fence` / `driver.poll_fence` before checking `tracker.finish_readback` for cancelled submission rejection.
- `slime open` only recognized `SLMCASE1`, `SLMCASE2`, and `SLMRUN02`.

## Commands and Observed Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="<isolated-target-dir>"

bash runtime/slime-rt-gpu/build.sh "$CARGO_TARGET_DIR/rt-gpu"
export SLIME_GPU_METAL="$CARGO_TARGET_DIR/rt-gpu/slime_gpu_metal"
export SLIME_T05_DUMP_JSON="$CARGO_TARGET_DIR/t05_metal_replay.json"

cargo test --locked --offline -p slime-gpu --test t05_device_replay --test g06_contracts_and_features -- --nocapture
node apps/dispatch/compute/device-replay-check.mjs "$SLIME_T05_DUMP_JSON"
cargo clippy --locked --offline -p slime-gpu --all-targets -- -D warnings
cargo test --locked --offline -p slime-cli --test t05_device_case --test t04_portable_case --test t04_batch_replay
cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test t05_device_case -- -D warnings
```

Observed output:
- `runtime/slime-rt-gpu/build.sh`: built `slime_gpu_metal` (`Apple M5 Max`, `apple9`, `Metal 4`, `INTEGRATED_GPU`, `max_queues: 4`, `subgroup_size: 32`).
- `g06_contracts_and_features`: **8 passed; 0 failed** (`0.19s`).
- `t05_device_replay`: **5 passed; 0 failed** (`0.25s`):
  - `T05_METAL_CAPTURE device=Apple M5 Max arch=apple9 driver=Metal 4 normal_rb=0 capture_rb=152 extra_rb=152 extra_staging=152 extra_syncs=2 restored_rb=Some(0) restored_syncs=Some(0) no_readback_restored=true`
  - `T05_METAL_TIMINGS gpu_ns=[Some(7249), Some(7291)]`
  - `T05_ODD_TILE_SLICE stage=1 lane=18 tile=2 lane_in_tile=2 odd_tail=true window=[16, 19] exp=0x41040000 act=0x41040001 ulp=Some(1)`
- `device-replay-check.mjs`: passed (`negativeControlsRejected: 2`, `isRealGpu: true`, `totalLanes: 19`, `oddTileTail: 3`, `extraReadbackBytes: 152`, `extraSyncBarriers: 2`, `noReadbackRestored: true`).
- `slime-gpu` `clippy --all-targets -- -D warnings`: **0 warnings / 0 errors** (`1.11s`).
- `t04_batch_replay`: **2 passed; 0 failed** (`28.71s`).
- `t04_portable_case`: **3 passed; 0 failed** (`0.67s`).
- `t05_device_case`: **1 passed; 0 failed** (`0.05s`).
- `slime-cli` `clippy --no-deps --bin slime --test t05_device_case -- -D warnings`: **0 warnings / 0 errors** (`29.94s`; 2 pre-existing `slime-stdlib` `FORKS_*` dead-code warnings unrelated to T05).

## Cost in Time and Size

- **Normal no-readback path (baseline and restored):** `0 B` host readback, `0` capture sync barriers (`total_lanes = 19`, `workgroup_size = [8, 1, 1]`, `odd_tile_tail = 3`, 2 compute stages).
- **Explicit diagnostic capture path:** `152 B` extra readback (`76 B` per stage), `152 B` staging copy, `2` extra host sync barriers (`1` per stage); Metal hardware timestamps `7,249 ns` and `7,291 ns`.
- **Restored path:** verified `0 B` readback and `0` capture sync barriers (`no_readback_restored = true`).
- **New third-party crates:** `0`.
- **Modified `runtime/` C/Obj-C lines:** `0`.

## Round 2 Review Fixes

Addressed all 6 fail-closed/honesty findings (plus non-blocking polish) from independent review (`helium-maple`):
1. Reject unexpected/unauthenticated keys in every decoded JSON object (`ensure_only_keys` in `device_replay.rs` and `device-replay-check.mjs`).
2. Enforce `reject_host_path` across all free-text fields (`backend.{device_name,vendor,architecture,driver_version,device_fingerprint}`, `precision.math_mode`, `plan.stage.{entry_name,buffer_bindings}`, `plan.resident_buffer.label`, `fence_outcome.detail`).
3. Return `ReplayVerdict::Inconclusive` for `CertificationTarget::DeviceTiming` when either record lacks completed hardware `gpu_ns` timestamps.
4. Fail closed with `Err(Validation)` in `ToleranceBased` when `max_abs_err` is `NaN`, negative, or non-finite.
5. Compute `is_odd_tile_tail` and `repro_window_lanes` consistently on truncated checkpoint mismatches inside `slice_first_divergence`.
6. Harden `apps/dispatch/compute/device-replay-check.mjs` with exact allowlists (`backend.kind`, `device_class`, `elem_kind`, `fence_outcome`), `extra_* === 0` when `!capture_enabled`, strict lowercase even hex validation, host-path checks, and 6 resigned negative controls.
7. Tighten `device_case.rs::is_device_replay` to check leading `"magic"` key, gate `can_certify_*` on non-`WithinUlps` precision, and clarify `ulp_distance_f32` doc comment.

Round 2 verification results:
- `g06_contracts_and_features`: **8 passed; 0 failed** (`0.07s`).
- `t05_device_replay`: **6 passed; 0 failed** (`0.08s`, live Apple M5 Max Metal 4: `normal_rb=0`, `capture_rb=152`, `extra_rb=152`, `extra_staging=152`, `extra_syncs=2`, `restored_rb=Some(0)`, `restored_syncs=Some(0)`, `no_readback_restored=true`, `gpu_ns=[Some(9500), Some(9250)]`).
- `device-replay-check.mjs`: PASS (`negativeControlsRejected: 6`).
- `slime-gpu` `clippy --all-targets -- -D warnings`: **0 warnings / 0 errors** (`5.84s`).
- `t04_portable_case`: **3 passed; 0 failed** (`4.91s`); `t05_device_case`: **1 passed; 0 failed** (`0.03s`); `slime-cli` `clippy --no-deps --bin slime --test t05_device_case -- -D warnings`: **0 warnings / 0 errors** (`1m 05s`).

## Open / Still Not True (Honest Status)

- **External hardware item (`plan.json` / `OWNER-LIST.md`):** `hardware: a real GPU for the timing half`. While this machine executed the real Apple M5 Max integrated Metal 4 path (including hardware timestamps `7,249 ns` / `7,291 ns`), timing qualification on discrete NVIDIA (PTX/Vulkan), AMD (Vulkan/ROCm), Intel (Vulkan/D3D12), Windows D3D12, Linux Vulkan, and browser WebGPU hardware remains open and unrun.
- `NativeGpuDriver` does not yet implement `submit_copy`, so diagnostic capture reads back directly through `begin_async_readback`/`wait_readback` on `MAP_READ`-flagged buffers rather than copying through a separate `StagingReadback` buffer.
- `slime-gpu` emits `SLMDEVR1` from Rust API calls; automatic CLI recording of arbitrary `@gpu` programs directly into `SLMDEVR1` files and automatic `apps/dispatch/compute/verify.mjs` integration remain follow-on work (`X06` / `X09` / `F03`).
- `cancelled_submission_replay_and_leaked_output_rejection` exercises `GpuExecutionSession::cancel_submission` against an in-flight async mock driver so cancellation happens deterministically before retirement; hardware cancellation timing on a real long-running GPU queue remains unmeasured.
- Full workspace CI (`tools/ci.sh`) and Linux/Windows hosted CI runs were not executed in this focused submission.

## Wave 1B Addendum — `--record-gpu PATH` CLI Wiring (`SLMDEVR1` + M01 Math Mode)

- **What changed:** Added `write_gpu_replay_envelope` in `crates/slime-cli/src/commands/shared.rs` and wired `--record-gpu PATH` into both `crates/slime-cli/src/commands/run/mod.rs` (listed in `COMMAND.help`, examples, and options) and `crates/slime-cli/src/commands/dev/mod.rs`.
  - Calls `try_compile_shaders` directly and fails closed on non-GPU modules.
  - Validates a matching M01 `GpuMathModeRecord` via `SlimerunArchive::record_gpu_math_mode` (`"cpu_oracle"`, `"exact"`, `max_ulps: 0`, real FIPS SHA-256 `shader_sha256` and `device_fingerprint`).
  - Emits an honest SHA-256-sealed `SLMDEVR1` `DeviceReplayRecord` (`GpuBackendKind::CpuOracle`, `GpuDeviceClass::SoftwareCpu`, inline `bytes_hex` source, `proof_sha256: None`, `no_readback_restored: true`) via `encode_json()` to `PATH`.
- **Focused verification:**
  ```sh
  cargo test --locked -p slime-cli --test w1b_cli_wiring
  cargo test --locked -p slime-cli --test cli_command_goldens
  cargo test --locked -p slime-cli --bin slime run_help_lists_and_demonstrates_every_parsed_option
  cargo clippy --locked --no-deps -p slime-cli --bin slime --test w1b_cli_wiring -- -D warnings
  ```
  - `w1b_cli_wiring`: **3/3 PASS** (includes `run_and_dev_record_gpu_emit_valid_slmdevr1_and_repair_accepts_it`, validating `slime open` via `.slimecase` and `slime repair --recording`).
  - `cli_command_goldens`: **2/2 PASS** (`26.73s`).
  - `run_help_lists_and_demonstrates_every_parsed_option`: **1/1 PASS** (`0.00s`).
  - `clippy`: **0 warnings, 0 errors**.
- **Scope notes:** `slime open` routes `*.slimecase` files to `portable_case::inspect` (which detects `SLMDEVR1`), while other extensions route to `v05_cli::cmd_open` (expecting `.slimerun`). GPU replay envelopes emitted by `--record-gpu` label execution honestly as `CpuOracle` / `SoftwareCpu` rather than claiming hardware GPU execution. Full workspace CI (`tools/ci.sh`) and Linux/Windows reruns remain open.

## Wave 1C Addendum (`NativeGpuDriver::submit_copy`)

Implemented `submit_copy` in `crates/slime-gpu/src/native_rt.rs` and added the `COPY` blit command in `runtime/slime-rt-gpu/slime_gpu_metal.m`, `runtime/slime-rt-gpu/slime_gpu_vulkan.c`, and `runtime/slime-rt-gpu/slime_gpu_d3d12.c`. Validates `u64` offset+len overflow, overlapping same-buffer ranges, queue indices, and buffer bounds fail-closed; uses `MTLBlitCommandEncoder` + `MTLEvent` fences + GPU timestamps on Metal.

Verified (Apple M5 Max, Homebrew Clang 23.1.8, branch `v0.1.0/feat/w1c-gpu-vulkan-rt-audio-e01-e08`, base `9d753c4b`):
```sh
cargo test --locked --offline -p slime-gpu --test w1c_native_rt_and_gpu --test g07_copy_telemetry --test t05_device_replay
```
- `w1c_native_rt_and_gpu`: `3 passed; 0 failed` (live Metal sync/async `copy_buffer`, `bytes_device_copied=128/192`, GPU timestamps present, overflow/overlap/queue/OOB rejected).
- `g07_copy_telemetry`: `1 passed; 0 failed`.
- `t05_device_replay`: `6 passed; 0 failed`.
- Still open: automatic CLI `@gpu` `SLMDEVR1` capture plumbing (Wave 1B) and Vulkan/D3D12 live hardware `COPY` execution (no Vulkan headers on macOS host; Windows D3D12 hardware unavailable).
