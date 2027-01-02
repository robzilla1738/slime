# Wave 2B (`wave2b-bench-net`) — X09, Q08, S05, Y07, K03, X04

- **Base SHA:** `0b3658dde9ca910b6639f68851161229f3941d93` (`origin/v0.1.0/fix/helium-v2-staging`)
- **Branch:** `v0.1.0/fix/helium2-wave2b-bench-net`
- **Host / Toolchain:** macOS 27.3.1 (`arm64`, Apple M5 Max, 18 cores); `rustc 1.100.1 (20ddd0171 2026-11-25)`; `Homebrew clang 23.1.8`; `node v26.15.1`; `Python 3.15.3`; `Apple Swift 6.4.4` (`iPhoneSimulator27.3.sdk`).
- **Compiler binary used for probes:** prebuilt release `slime` passed via `SLIME_BIN` (zero hardcoded local paths in committed files).
- **Files changed:** strictly within assigned ownership (`crates/slime-net/ffi/`, `bench/v010/x09/`, `bench/v010/q08/`, `bench/game_sdk/verify_gpu.mjs`, `packages/kernel/linux_mod/Kbuild`, `apps/mobile_host/ios/SlimeMobileHost/MobileHostModel.swift`, and this evidence file). Note: the assignment named `packages/kernel/os/linux_mod/Kbuild`, which does not exist in this repository; the actual module `Kbuild` is `packages/kernel/linux_mod/Kbuild`.

## Summary of Changes & Live Results

### 1. P1 · X09 — Compiled Native Slime `batch=32` CNN Benchmark (`bench/v010/x09/`)
- Added `run_slime_native_cnn_probe` in `bench/v010/x09/verify_x09.py` (with `SLIME_BIN` env fallback instead of hardcoded paths), compiling a standalone native release Mach-O binary that reads the pinned `image_batch32_rgb_32x32.bin` and `cnn_weights_f32.bin` fixtures via capability-explicit `Fs.open` (`SLIME_GRANT_FS_ROOT` + `SLIME_GRANT_FS_RO=1`), decodes weights with `f32.from_bits`, runs `batch=32` `Conv2d(3->8,3x3,p=1)+ReLU -> MaxPool(2x2) -> Conv2d(8->16,3x3,p=1)+ReLU -> GlobalAvgPool -> Linear(16->4)`, and outputs exact IEEE-754 `to_bits()` logits for oracle comparison.
- Added `bench/v010/x09/test_native_cnn.py` verifying compilation, `32/32` accuracy, `< 1e-5` error vs NumPy FP64, and fail-closed rejection on a truncated fixture.
- Live result (`results_macos_arm64.json`):
  - `slime_native_b32_cnn`: `141,144 B` release Mach-O (`82,240 B` code), `84.807 ms` (`377.33 img/s`), `32/32` accuracy, `max_abs = 2.764e-06`, `mean_abs = 6.237e-07`, `max_ulp_f32 = 152`, **`matches_c_scalar_f32_sha256: true`** (`6da2880d0229a7919d77a5e277a93820145bf1b54f22b04ca34bcf4b2d946eef`).
  - `slime_native_b32_stencil`: `50,232 B` release Mach-O, `186.73 ms`, `abs_err_center = 9.317e-08`.
  - Full `verify_x09.py`: `84` runs, `20` strided/contiguous SHA-256 pairs, `edge_science` 4/4 VM & 4/4 JIT, `gpu.wasm` `782 B` raw / `446 B` gzip, `f64_cnn=7.903e-07`, `f64_stencil=1.221e-15`, `mismatch_lane=64`, `reclaim_metal=0B`, `reclaim_mps=0B`.
  - `test_native_cnn.py`: `1/1 OK` (`1.549s`).

### 2. P1 · Q08 — Per-Child Peak RSS & `95k` / `<50 ms` `dev --watch` Check (`bench/v010/q08/`)
- `bench/v010/q08/run_q08.py`: replaced the cumulative `resource.getrusage(resource.RUSAGE_CHILDREN)` fallback with POSIX `os.wait4` per-child peak RSS (draining stdout/stderr pipes via threads to prevent deadlocks and keeping stderr free of `/usr/bin/time` footers), keeping `/usr/bin/time -l`/`-v` as fallback if `os.wait4` is unavailable, and failing loudly instead of silently returning cumulative RSS.
- `bench/v010/q08/verify_dev_watch.py`: replaced blind `time.sleep(0.8)` races with line-by-line JSON event synchronization (`ready` -> `reload` -> `reload`), added `SLIME_BIN` default, closed subprocess pipes in `finally`, and added `--scale-95k` / `--max-reload-ms` (default `50.0 ms` under `--scale-95k`, fail-closed exit `1` when exceeded while printing full JSON).
- Added `bench/v010/q08/tests/test_wave2b_q08.py`.
- Live results:
  - `python3 -B -W error::ResourceWarning bench/v010/q08/tests/test_wave2b_q08.py`: **3/3 OK** (`6.984s`, 80 MB child followed by 1 MB child confirms isolated per-child RSS `< 40 MB`).
  - `python3 -B bench/v010/q08/tests/test_review_aspen_q08_adversarial.py`: **20/20 OK** (`1.192s`).
  - `python3 -B bench/v010/q08/verify_dev_watch.py --slime "$SLIME_BIN" --scale-95k --timeout-s 45`: **exit `1` (`Q08_DEV_WATCH_OVER_BUDGET`, honest fail-closed)** — generated `95,001` lines, `init_ms = 6772.823`, live `100 -> 105 -> 100` (`swapped = [1, 1]`), **`reload_ms = [534.928, 495.609]`** (`max_reload_ms = 50.0`). Root cause of the >50 ms single-file CLI turnaround is full single-file re-read/re-parse/re-check inside `slime-cli`/`slime-db` (outside this slice's ownership); `b04_dev_engine` measures only the MIR->Cranelift swap itself (`< 1 ms`).

### 3. P1 · S05 — Shared `AdmissionBudget` in `slime-net-ffi` (`crates/slime-net/ffi/`)
- Updated `crates/slime-net/ffi/src/h3.rs` to initialize a single process-wide `slime_io::AdmissionBudget::new(max_connections, max_connections.min(4))` shared with `Provider::with_budget(...)` (matching `slime-cli`'s `OsNet` + `Http3` policy), plus strict `SLIME_H3_MAX_CONNECTIONS` parsing (`1..=256`, failing closed on `0`, non-digits, or `> 256`).
- Exported `slime_cap_net_h3_admission_acquire`, `slime_cap_net_h3_admission_release`, and `slime_cap_net_h3_admission_snapshot` with non-recycling lease handles so native C callers share the exact same TCP/UDP admission counter as HTTP/3 without touching `runtime/` (46,397 ratchet untouched) or `Cargo.lock`.
- Added `crates/slime-net/ffi/tests/helium2_s05_admission.c`.
- Live results:
  - `cargo clippy --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo clippy --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml --features secure-h3 --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo build --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml --features secure-h3`: **PASS**.
  - `SLIME_GRANT_NET="loopback" SLIME_H3_MAX_CONNECTIONS=2 helium2_s05_admission`: **PASS** (1 TCP + 1 UDP fills cap; extra acquire and H3 `listen` fail closed with `WouldBlock = 4`; double release returns `StaleHandle = 16`; invalid kind returns `InvalidInput = 9`; null snapshot returns `InvalidInput = 9`; counters return to `0`).
  - `SLIME_GRANT_NET="loopback" s05_h3_complete_ffi`: **PASS**.
  - `SLIME_H3_MAX_CONNECTIONS=999` and unset `SLIME_GRANT_NET`: **both rejected as expected**.

### 4. P2 · Y07 — `text3d`/`msdf`/`rayquery`/`bvh` in `bench/game_sdk/verify_gpu.mjs`
- Extended `bench/game_sdk/verify_gpu.mjs` to assert and execute all 6 Wasm exports (`game_msdf_generate`, `game_sdf_generate`, `game_msdf_sample`, `game_bvh_build`, `game_bvh_trace`, `game_bvh_brute_closest`) including negative controls, upload the generated `8x8` MSDF atlas to a real Metal/WebGPU `rgba8unorm` texture with byte-exact readback verification, and verify BVH vs brute-force oracle parity, shadow `any_hit`, misses, and order-independent `(t, prim_id)` tie-breaking within `1e-6`.
- Live result on Apple M5 Max Metal 3:
  - `materialParityMaxDiffByte: 0`
  - `text3dMsdf`: `centerCoverage: 1`, `cornerCoverage: 0`, `gpuTextureReadbackMatched: true`, `negativeControls: "pass"`
  - `rayqueryBvh`: `nodeCount: 5`, `tieBreakPrimId: 0`, `bruteOracleParity: true`, `shadowAnyHit: true`, `negativeControls: "pass"`
  - All 5 scenes rendered cleanly; `1,000,000` instances: `medianMs: 4.955` (`201.8 fps`).

### 5. P2 · K03 — Freestanding Kernel Build Flags (`packages/kernel/linux_mod/Kbuild`)
- Added `-ffreestanding` unconditionally to `ccflags-y` and added `-mno-red-zone -mcmodel=kernel` strictly for `x86_64` / default `ARCH` (excluded on `arm64`, `riscv`, and `i386`/`x86`).
- Verified evaluated flags with `make -s -f <tmp>` across `ARCH=""`, `x86_64`, `arm64`, `riscv`, `i386`, and validated `clang -target x86_64-unknown-linux-gnu -std=gnu11 -Wall -Wextra -Werror -ffreestanding -mno-red-zone -mcmodel=kernel -fsyntax-only -x c packages/kernel/linux_mod/slime_kmod_abi.h` (**PASS**).

### 6. P2 · X04 — Guarded AVFoundation & UIKit Hooks (`apps/mobile_host/ios/SlimeMobileHost/MobileHostModel.swift`)
- Replaced `set_keyboard_visible: nil` with a `#if canImport(UIKit)` main-queue hook calling `resignFirstResponder` (`visible == 0`) or locating the `"slime.editor"` `UITextView` in connected window scenes and calling `becomeFirstResponder()` (`visible != 0`).
- Replaced the hardcoded `"avcapture://authorized-ready"` string in `capture_camera` with a real `#if canImport(AVFoundation)` `AVCaptureSession` + `AVCapturePhotoOutput` + `PhotoCaptureCoordinator` (returning `-EACCES`, `-ENODEV`, `-EBUSY`, `-ETIMEDOUT`, `-EIO`, `-ENAMETOOLONG`, or `-ENOSYS` honestly when unavailable or failing, and writing real JPEG bytes to `storageURL` when a camera exists).
- Verified:
  - `xcrun swiftc -parse apps/mobile_host/ios/SlimeMobileHost/MobileHostModel.swift`: **PASS**.
  - `xcrun swiftc -typecheck -warnings-as-errors -target arm64-apple-ios17.0-simulator -sdk "$SDK" -parse-as-library ...`: **PASS** (`iPhoneSimulator27.3.sdk`, 0 warnings, 0 errors).

## Commands Executed

```sh
SLIME_BIN="$SLIME_BIN" python3 -B bench/v010/x09/verify_x09.py "$SLIME_BIN"
SLIME_BIN="$SLIME_BIN" python3 -B bench/v010/x09/test_native_cnn.py
SLIME_BIN="$SLIME_BIN" python3 -B -W error::ResourceWarning bench/v010/q08/tests/test_wave2b_q08.py
python3 -B bench/v010/q08/tests/test_review_aspen_q08_adversarial.py
python3 -B bench/v010/q08/verify_dev_watch.py --slime "$SLIME_BIN" --scale-95k --timeout-s 45
cargo clippy --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml --features secure-h3 --all-targets -- -D warnings
cargo build --locked --offline --manifest-path crates/slime-net/ffi/Cargo.toml --features secure-h3
WEBGPU="$PWD/target/gpu-probes/node_modules/webgpu/index.js" node bench/game_sdk/verify_gpu.mjs "$OUT/web" "$OUT/gpu"
clang -target x86_64-unknown-linux-gnu -std=gnu11 -Wall -Wextra -Werror -ffreestanding -mno-red-zone -mcmodel=kernel -fsyntax-only -x c packages/kernel/linux_mod/slime_kmod_abi.h
xcrun swiftc -parse apps/mobile_host/ios/SlimeMobileHost/MobileHostModel.swift
xcrun swiftc -typecheck -warnings-as-errors -target arm64-apple-ios17.0-simulator -sdk "$SDK" -parse-as-library -I "$OUT" -I apps/mobile_host/shared -import-objc-header apps/mobile_host/ios/Bridge.h apps/mobile_host/ios/SlimeMobileHost/*.swift
```

## Remaining Open Items (Honest Disclosure)

- **Q08 single-file 95k-line CLI reload latency:** `slime dev --watch --json` measured `534.928 / 495.609 ms` (vs `50.0 ms` bar); fixing incremental single-file re-lex/re-parse requires `crates/slime-cli/` + `crates/slime-db/`.
- **X09 native scalar CNN speed gap:** pure-Slime native release `batch=32` CNN (`84.807 ms`, bit-exact vs C `scalar_f32`) trails C `scalar_f32` (`4.932 ms` / tuned NEON `1.107 ms` / Accelerate `0.446 ms`); compiler vectorization/loop opts belong to `crates/slime-llvm/` (`wave2b-llvm`).
- **S05 C runtime auto-wiring:** `runtime/slime-rt-io/slime_cap_net.c` was not modified (outside ownership and subject to the `46,397` ratchet); C callers opt into the shared budget via `slime_cap_net_h3_admission_{acquire,release,snapshot}`.
- **K03 & X04 external environments:** live Linux `kbuild`/kernel headers/KASAN and physical iPhone camera capture + soft-keyboard hardware checks remain open external hardware items.
- **No `results-macos-arm64.json` change in Q08:** the committed Q08 baseline dataset remains verified by `test_review_aspen_q08_adversarial.py`; re-running a full 30-block quiet-host Q08 campaign remains open.

## Round 2 Fixes (`rev-gamma` Blind Review `b0ec714d`)

- Merged `origin/v0.1.0/review/helium2-wave2b-bench-net` (`b0ec714d20cb564d347286dd1bd8a7dd91ab778c`) verbatim (`bench/v010/q08/tests/test_rev_gamma_blind_bench_net.py` untouched).
- **`bench/v010/q08/verify_dev_watch.py`:**
  1. Switched subprocess pipes to unbuffered binary (`bufsize=0`) and replaced `readline()` behind `selectors` with `os.read(fd, 4096)` into a persistent `bytearray` buffer drained before polling (eliminating `BufferedReader` deadlock on coalesced writes).
  2. Rejected non-finite or `<= 0` `max_reload_ms` explicitly (`ValueError`, exit nonzero) and validated all `init_ms` / `reload_ms` values are finite and `>= 0` before computing `max(reload_ms)`.
- **Cleanups:** moved `utf8Count < outCap` check ahead of `data.write(to: photoURL, options: .atomic)` in `MobileHostModel.swift` (no orphan `.jpg` on `-ENAMETOOLONG`); tightened `verify_x09.py` CNN logit assertion to `< 1.0e-5` matching `test_native_cnn.py`.
- **Round 2 verification (all green):**
  - `python3 -B -W error::ResourceWarning bench/v010/q08/tests/test_rev_gamma_blind_bench_net.py -v`: **14/14 OK** (`75.988s`).
  - `python3 -B -W error::ResourceWarning bench/v010/q08/tests/test_wave2b_q08.py`: **3/3 OK** (`8.459s`).
  - `python3 -B bench/v010/q08/tests/test_review_aspen_q08_adversarial.py`: **20/20 OK** (`1.491s`).
  - `python3 -B bench/v010/x09/test_native_cnn.py`: **1/1 OK** (`1.494s`).
  - `xcrun swiftc -parse` & `iPhoneSimulator27.3.sdk` `xcrun swiftc -typecheck -warnings-as-errors`: **PASS**.

