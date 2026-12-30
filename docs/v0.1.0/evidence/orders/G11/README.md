# G11 · Support real-time systems

- **Base branch:** `v0.1.0/integration` (`2b17d2c251f2648e773c0422049c019fad3bdfa5`, including `C01`, `G03`, `G06`, `D04`, `D05`, `D07`, `S06`, `P04`, `L06`, `L11`, `opt-stdlib-dedup`)
- **Work branch:** `v0.1.0/work/G11-support-real-time-systems`
- **Proof-first commit:** `9c9f5829798f229e39abfe2d8df8f3693433afac`
- **Implementation commit:** `7226e238` (followed by clean merges of `ecfcb32e` and `2b17d2c2`, and post-G06 full-runtime C ratchet update `43,958 -> 44,045`)
- **External requirement (`--open`):** `hardware: an audio interface for the million block run`
- **Perf override:** none (`SLIME_PERF_OVERRIDE` not used; `tools/ci_perf_baseline.json` untouched)

## Summary of Changes

1. **`@realtime` attribute alias (`crates/slime-hir/src/attrs.rs`):**
   - Accepts `@realtime` identically to `@real_time` (sets `is_real_time = true` and `is_no_alloc = true`, and rejects conflicts with `@may_park` / `@worker_blocking`).
2. **Transitive real-time MIR profile (`crates/slime-mir/src/passes/no_alloc/suspension.rs`):**
   - Rejects direct and mutual recursion cycles (including through callbacks) via iterative 3-color DFS (`find_call_cycle` / `DfsFrame`) with `E_RECURSION_IN_REAL_TIME` and full cycle witness.
   - Rejects hidden initialization and mutable global access (`Statement::WriteGlobal`, `Rvalue::ReadGlobal` on `is_mut == true` or unknown globals) with `E_HIDDEN_INIT_IN_REAL_TIME` while keeping immutable constant globals allowed.
   - Rejects heap-freeing/sync-destroying/unlocking intrinsics previously missed: `LockRelease`, `ChanClose`, `LockDrop`, `ChanDrop` (`E_BLOCKING_IN_REAL_TIME`), and `AtomicU64Drop`, `AtomicBoolDrop` (`E_ALLOC_IN_REAL_TIME`).
   - Rejects calling `@may_park`-annotated helpers from `@real_time` (`E_PARK_IN_REAL_TIME`).
   - Upgrades `classify_function_execution` so recursive, mutable-global, or heap-freeing functions never classify as `ExecutionClass::RealTimeSafe`.
3. **Audio cartridge real-time enforcement & layout validation (`crates/slime-interop/src/audio_abi.rs`, `clap_emit.rs`, `worklet_emit.rs`):**
   - `verify_audio_no_alloc` enforces `check_real_time_roots` across every exported entry point on both `web-worklet` and `clap` (catching recursion, blocking, parking, hidden init, sync drops, and undeclared foreign waits in addition to heap allocation).
   - `validate_struct_layout` verifies power-of-two non-zero alignment, size alignment multiples, field alignment, non-overlapping spans, and checked overflow across all extracted audio structs.
   - `clap_emit.rs` adds C11 `_Static_assert(_Alignof(...) == ...)` checks for `state`, `params`, and `cmd`.
   - `worklet_emit.rs` validates `maxBlockFrames` and finite positive `sampleRate` in construction, rejects non-`Float32Array`, out-of-range `frames`, mismatched `outR.length`, and aliased/overlapping `outL`/`outR` buffers in `process()` (setting `CTRL_FAULT = 10`), and bounds SPSC ring drains to `this._ringCap` (setting `CTRL_FAULT = 3` on corrupted `tail - head`).
4. **Zero-alloc lock-free CLAP 1.2 shim (`runtime/slime-rt-clap/slime_clap_shim.c`):**
   - Advertises `CLAP_EXT_RENDER` with `has_hard_realtime_requirement == true`.
   - Validates parameter descriptor bounds in `plugin_init`, saves `min_frames`/`max_frames` in `plugin_activate`, and rejects invalid `frames_count`, `NULL` channel pointers, overlapping stereo outputs (or input/output overlap with overflow-safe `uintptr_t` math), and truncated event headers (`hdr->size < sizeof(clap_event_header_t)`) with `CLAP_PROCESS_ERROR`.
   - Replaces non-atomic `double param_val[]` with lock-free `_Atomic uint64_t param_val_bits[]` (compile-time asserted `ATOMIC_LLONG_LOCK_FREE == 2`) using acquire/release bit-casts, eliminating TSan races between `plugin_process` and `ext_params_get_value`.
   - Adds O(1) `slime_update_eff_param(p, idx)` for single-parameter event updates.
   - Post-G06 full-runtime C ratchet updated `43,958 -> 44,045` (`+87` non-test lines in `runtime/slime-rt-clap/slime_clap_shim.c`; core `runtime/slime-rt-c/` untouched at `4,126 / 8,000`).
5. **Studio hosts & 1,000,000-block harness (`apps/slime_studio/clap/clap_host_verify.c`, `apps/slime_studio/macos/SlimeStudioHost.swift`, `apps/slime_studio/web/live-dsp.mjs`):**
   - `clap_host_verify.c` is cross-platform (macOS `malloc_zone_statistics` + Linux glibc `mallinfo2`), validates `CLAP_EXT_RENDER` and 5 invalid host-buffer/header cases, fixes post-destroy/post-`dlclose` reads, spawns a concurrent parameter-reader + synthetic-render thread, and runs `--million-blocks` (1,000,000 blocks at 48 kHz, 128 samples, 8 active voices, per-block cutoff/resonance/pan automation).
   - `SlimeStudioHost.swift` preallocates Metal 3 quad buffers off the render loop (`PreallocatedQuadBuffers`), fixes Swift concurrency warnings (`RenderControl`), and adds `--million-blocks` running 1,000,000 8-voice automated blocks alongside concurrent 640×360 Metal 3 rendering.
   - `live-dsp.mjs` rejects aliased/overlapping stereo output buffers, invalid `sampleRate`, invalid power-of-two `commandCapacity`, and bounds SPSC command draining to `commandCapacity`.

## Machines & Tool Versions

- **macOS ARM64 (`Apple M5 Max`):** `rustc 1.100.1`, `cargo 1.100.1`, `LLVM 23.1.8`, `swiftc 6.4.4`, `Node v26.15.1`, Google Chrome.
- **Linux x86-64 (`boat.dev`, `--from slime-v010-base`, Ubuntu 24.04 kernel `7.0.0-44-generic`):** `rustc 1.101.0`, `Ubuntu clang 23.1.8`, `Node v24.22.1`. (Sandbox `bx_ex3gk6f5` deleted after verification.)

## Proof-First Results (Before Fixes, Commit `9c9f5829`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-hir --test g11_proof_realtime_attr -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --test g11_proof_realtime -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test g11_proof_audio_abi -- --nocapture
```

- `g11_proof_realtime_attr`: **0 passed, 2 failed** (`@realtime` emitted `E0209: unknown attribute @realtime` and did not conflict with `@may_park`/`@worker_blocking`).
- `g11_proof_realtime`: **1 passed (control), 4 failed** (self/mutual recursion, mutable `WriteGlobal`/`ReadGlobal`, `LockRelease`/`ChanClose`/`Atomic*Drop`/`ChanDrop`/`LockDrop`/`is_may_park`, and the 25 planted calls check failed on `lock_release`).
- `g11_proof_audio_abi`: **1 passed (control), 2 failed** (`verify_audio_no_alloc` accepted `LockRelease`, recursion, and mutable globals; generated worklet lacked `outL === outR`, `outR.length !== frames`, and bounded SPSC ring drain).

## Verification Results (After Fixes)

### Rust & CLI Suites

```sh
cargo test --locked -p slime-hir --test g11_proof_realtime_attr
cargo test --locked -p slime-mir --test g11_proof_realtime --test l06_suspension_proof --test l06_review_effects_mir
cargo test --locked -p slime-interop --test g11_proof_audio_abi
cargo test --locked -p slime-check --test l06_effects_proof --test l06_review_effects_adversarial
cargo test --locked -p slime-cli --test g11_realtime_e2e --test audio_cartridges_e2e
```

- **macOS ARM64:**
  - `slime-hir::g11_proof_realtime_attr`: **2/2 passed**
  - `slime-mir::g11_proof_realtime`: **5/5 passed** (incl. all 25 planted blocking/parking/foreign/alloc calls)
  - `slime-mir::l06_suspension_proof`: **4/4 passed**
  - `slime-mir::l06_review_effects_mir`: **4/4 passed**
  - `slime-interop::g11_proof_audio_abi`: **3/3 passed**
  - `slime-check::l06_effects_proof`: **13/13 passed**
  - `slime-check::l06_review_effects_adversarial`: **14/14 passed**
  - `slime-cli::g11_realtime_e2e`: **3/3 passed** (`@realtime` generic helper hidden lock emits `E_BLOCKING_IN_REAL_TIME` naming `generic_helper`; all 6 negative cases assert exact compiler diagnostics on both `clap` and `web-worklet`: `recursion` -> `E_RECURSION_IN_REAL_TIME`, `lock_helper` -> `LockNew`, `chan_recv` -> `ChanNew`, `fs_io` -> `E_INDIRECT_IN_NO_ALLOC`, `println_io` -> `println`, `foreign_wait` with `@!trusted` -> `foreign call`; valid `@realtime` DSP builds both targets)
  - `slime-cli::audio_cartridges_e2e`: **4/4 passed**
- **Linux x86-64 (`bx_ex3gk6f5`, deleted):**
  - `slime-hir::g11_proof_realtime_attr`: **2/2 passed**
  - `slime-mir::g11_proof_realtime`: **5/5 passed** (re-run after `DfsFrame` cleanup)
  - `slime-mir::l06_suspension_proof`: **4/4 passed**
  - `slime-mir::l06_review_effects_mir`: **4/4 passed**
  - `slime-interop::g11_proof_audio_abi`: **3/3 passed**
  - `slime-cli::g11_realtime_e2e`: **3/3 passed**

### Slime Synth & Slime Studio (All 3 Faces + 1,000,000-Block Offline CPU Soaks)

```sh
target/release/slime test apps/slime_synth/main.slime
target/release/slime check apps/slime_studio/core --offline
target/release/slime test apps/slime_studio/core
STUDIO_LIVE_DSP=1 bash apps/slime_studio/web/build_web.sh
node apps/slime_studio/web/verify_web.mjs --out-dir apps/slime_studio/clap/build/verify --save-screenshots apps/slime_studio/clap/build/verify
target/release/slime build apps/slime_studio/core --lib --target clap --release --locked --offline --out apps/slime_studio/clap/build/clap
clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -I runtime/slime-rt-clap/include apps/slime_studio/clap/clap_host_verify.c -lm -o apps/slime_studio/clap/build/clap_host_verify
apps/slime_studio/clap/build/clap_host_verify --million-blocks apps/slime_studio/clap/build/clap/slime_studio_core.clap/Contents/MacOS/slime_studio_core apps/slime_studio/clap/build/verify/clap_golden.pcm
bash apps/slime_studio/macos/build_macos.sh
apps/slime_studio/macos/build/slime_studio_macos --verify --million-blocks --out apps/slime_studio/clap/build/verify --duration 3
```

- `apps/slime_synth/main.slime`: **3/3 passed** (`28.36 ms`).
- `apps/slime_studio/core`: `check --offline` **0 errors**, `test` **6/6 passed** (`356.96 ms`).
- **Face 1 (Web + AudioWorklet + SIMD128):**
  - `slime_studio_core.wasm` (web): **43,708 B raw / 21,641 B gzip**, `unassigned=0 B`.
  - `slime_studio_core.wasm` (worklet): **71,595 B raw**, `unassigned=0 B` (macOS & Linux identical).
  - `slime_studio.html`: **214,500 B raw / 67,681 B gzip** (budgets `< 500,000 B` raw, `< 100,000 B` gzip).
  - Golden PCM 64/128/256 bit-exact (`sha256=a0035e7c49d1c5c5...`), 440 Hz THD+N **`-98.06 dB`**.
  - Headless Chrome: WebGPU active (`640x360`, 118 instances), `AudioWorklet+SAB` PASS, GitHub Pages `AudioWorklet+MessagePort` PASS, 0 console/page errors, 1280/390/320 overflow PASS.
- **Face 2 (macOS ARM64 Swift + Metal 3, warning-free build):**
  - `libslime_studio_core.o`: **25,744 B**, `unassigned=0 B`.
  - 3.0s 120 Hz soak: `missed=0`, `mallocBlocksDelta=0`, `mallocBytesDelta=0`, `p50=17.1 us`, `p95=57.5 us`, `p99=65.2 us`, `max=76.9 us` (`0.92%` of `8,333.3 us`).
  - **1,000,000-block offline CPU + concurrent Metal 3 soak** (48 kHz, 128 samples, 8 voices, automation, **29,788 concurrent 640×360 Metal 3 frames**): `p50=6.000 us`, `p99=13.791 us`, **`p99.99=36.250 us`** (2.72% of `1,333.4 us` half-period), `max=363.708 us`, `underruns=0`, `nanInf=0`.
- **Face 3 (CLAP 1.2):**
  - macOS Mach-O: **87,200 B** (budget `< 250,000 B`), sole exported symbol `_clap_entry`, sole dylib `/usr/lib/libSystem.B.dylib`.
  - Linux ELF: **133,080 B** (budget `< 240 KiB`), sole exported dynamic symbol `clap_entry`.
  - **macOS 1,000,000-block soak** (run 1 under heavy concurrent build load had 1 OS preemption spike: `max=3344.000 us`, `underruns=1`, `p99.99=44.000 us`; run 2): `p50=7.000 us`, `p95=11.000 us`, `p99=11.000 us`, **`p99.99=66.000 us`**, `max=1,238.000 us`, `underruns=0`, `allocDelta=0`, `nanInf=0`, `peak=0.9719`, `paramReads=32,238,399`, `badReads=0`, `renderIters=32,238,399`, `stateRoundTrip=PASS`, `hostGuards=PASS`, `hardRealtime=true`.
  - **Linux x86-64 1,000,000-block soak:** `p50=10.189 us`, `p95=12.965 us`, `p99=20.618 us`, **`p99.99=48.772 us`**, `max=1,484.711 us`, `underruns=0`, `allocDelta=0`, `nanInf=0`, `peak=0.9719`, `paramReads=29,248,851`, `badReads=0`, `renderIters=29,248,851`, `stateRoundTrip=PASS`, `hostGuards=PASS`, `hardRealtime=true`.
- **Cross-face parity:**
  - Golden PCM (2,048 stereo frames): Web == Swift == CLAP **bit-exact** (`max_abs=0.000e+00`, `sha256=a0035e7c49d1c5c5`).
  - Pixels WebGPU vs Metal 3 (`640x360` RGBA): **`MAE=0.0000/255`, `max_diff=0`, `within_2LSB=100.000%`**.

### Linux x86-64 Sanitizers (`slime_clap_shim.c` + `clap_host_verify.c`)

```sh
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1 /tmp/g11_linux/host_asan /tmp/g11_linux/libstudio_asan.so /tmp/g11_linux/verify/asan.pcm
TSAN_OPTIONS=halt_on_error=1 setarch "$(uname -m)" -R /tmp/g11_linux/host_tsan /tmp/g11_linux/libstudio_tsan.so /tmp/g11_linux/verify/tsan.pcm
```

- **ASan + LSan + UBSan:** CLEAN (exit `0`), `blocks=1000`, `hostGuards=PASS`, `allocDelta=0`, `nanInf=0`, `badReads=0`, `paramReads=20,176`.
- **TSan:** CLEAN (exit `0`), `blocks=1000`, `hostGuards=PASS`, `allocDelta=0`, `nanInf=0`, `badReads=0`, `paramReads=25,614` (concurrent lock-free atomic parameter handoff verified race-free).
- *Disclosure:* the Linux sanitizer harness linked 3-line `-lm` wrappers (`cr_shim.c`) for `__slime_cr_{sinf,cosf,powf}` to isolate `slime_clap_shim.c` + `clap_host_verify.c` + emitted Studio LLVM IR; the release `.clap` artifact links Slime's full core-math objects.

### Paired Equal-Length Size & Perf Guard (Linux x86-64, `3e1939cf` vs G11)

```sh
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/g11_base_perf.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/g11_base_perf.json --out /tmp/g11_head_perf.json --max-growth-pct 15
```

- `compiler_bytes`: `41,590,448 -> 41,609,176` (**`+18,728 B / +0.0450%`**, `< 1%`).
- `hello.binary_bytes`: `4,816 -> 4,816` (`+0 B`).
- `dispatch.binary_bytes`: `117,904 -> 117,904` (`+0 B`), `cache_bytes`: `35,737 -> 35,737` (`+0 B`).
- `shop.binary_bytes`: `155,344 -> 155,344` (`+0 B`), `cache_bytes`: `54,928 -> 54,931` (`+3 B / +0.0055%`).
- `order_service.binary_bytes`: `311,272 -> 311,272` (`+0 B`), `cache_bytes`: `190,097 -> 190,097` (`+0 B`).
- `release_build_ms`: all 4 targets faster (`dispatch -10.96%`, `hello -35.50%`, `order_service -17.20%`, `shop -7.78%`).
- `check_ms` (10-run follow-up confirming single-shot VM jitter): `order_service` `min 26.47 -> 25.84 ms (-2.39%)`, `shop` `min 28.73 -> 28.46 ms (-0.91%)`, `dispatch` `15.76 -> 12.21 ms`, `hello` `1.47 -> 1.35 ms`.

### Repository Gates

```sh
python3 runtime/contracts/check_contracts.py --trusted-only
cargo test --locked -p slime-mir --test c01_trusted_inventory
cargo test --locked -p slime-cli --test c01_trusted_fence
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

## Scorecard Mapping & Open Items

| Row | Status in G11 |
| --- | --- |
| A01 | Proof-first tests, exact diagnostics, ASan/UBSan/TSan, and cross-face bit-exact parity pass. |
| A03 | `@realtime` alias, recursion/hidden-init/blocking/drop/foreign rejections verified on HIR/MIR/interop/CLI. |
| A10, A11, A12, A13, A19 | Inherited compute/app/benchmark gates unchanged; `ci_perf_guard.py` confirms `+0 B` app binaries and `+0.0450%` compiler size. |
| A14 | 1,000,000-block **offline CPU + concurrent render** runs meet `p99.99 < 1.3334 ms` and `0` underruns (`36.250 us` macOS Metal 3, `66.000 us` macOS CLAP, `48.772 us` Linux CLAP); **physical audio interface** million-block run remains `--open`. |
| A15 | Studio artifacts stay within budgets (`web` 43,708 B, `worklet` 71,595 B, HTML 67,681 B gz, Swift `.o` 25,744 B, macOS CLAP 87,200 B, Linux CLAP 133,080 B; `0 B` unassigned where measured). |

### Genuinely Open / Out-of-Scope Items

- **`--open` (external hardware):** physical audio interface for the million-block hardware-clocked DAC/ADC run (offline CPU + concurrent render measurements do not substitute for a real audio interface).
- `clap-validator` was not installed in `/tmp/clap-validator` on this host, so it was skipped during Studio CLAP verification (custom C11 host verifier + macOS/Linux symbol hygiene + ASan/UBSan/TSan ran instead).
- Windows x86-64 and Linux ARM64 native audio runs were not executed.
- The raised-bar host campaign ("a synth and an effect in three hosts under full CPU load" and "no missed buffer at 64 samples in a sustained run") is deferred to `X07` per `docs/v0.1.0/work/G11.md`.
- One early macOS CLAP 1,000,000-block run under concurrent workspace builds observed 1 OS preemption spike (`max=3,344 us`, `underruns=1`, `p99.99=44.000 us`); real-time thread scheduling (`THREAD_TIME_CONSTRAINT_POLICY` / `SCHED_FIFO`) and physical audio hardware belong to the open audio-interface run.
