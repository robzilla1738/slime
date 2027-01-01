# Q04 Evidence — Qualify Installations and Devices

- **Order:** `Q04` (`v0.1.0/work/Q04-qualify-installations-and-devices`)
- **Base integration:** `5ac80c96` (`origin/v0.1.0/integration`, after `X06` PR #546)
- **Machine (redacted inventory SHA-256 `7b93e57f898a9e2f4e84f728817621beb9d96475b479d241d5acaa154021c14f`):**
  - **OS:** macOS `27.3.1` (`BuildVersion 26C91`, `Darwin 27.3.0`, `arm64`)
  - **CPU:** Apple M5 Max (`18` logical cores; features `neon`, `arm.FEAT_AES`, `arm.FEAT_SHA256`, `arm.FEAT_FP16`, `arm.FEAT_DotProd`, `arm.FEAT_SME`)
  - **SDK:** macOS SDK `27.3`, `Xcode 27.3`, iOS Simulator SDK `27.3`, Android SDK absent (`android_sdk: false`)
  - **Device / Driver:** Apple M5 Max (`40` GPU cores, `sppci_vendor_Apple`, `Metal` / `spdisplays_metal4`)
  - **Browsers:** `Google Chrome 159.0.8154.113`, `Mozilla Firefox 162.0.1` (Nightly), `Safari 27.3.1` (`safaridriver`, Remote Automation disabled), Playwright WebKit cache present
  - **Audio host:** `CoreAudio` (`2` output devices, sample rates `[44100, 48000]`)
  - **Toolchain:** `rustc 1.100.1`, `Homebrew clang 23.1.8`, `Node v26.15.1`, `Python 3.15.3`, `slime` release (`sha256: cc70190099a024323a602689a94041806dca9f8a4a89caaab710449852e47e66`), `qemu-system-{arm,aarch64,riscv32,x86_64} 11.2.0`, `docker` CLI installed (daemon unavailable)
  - **Profile / Loader / Privileges:** `release`, offline mode, `dyld` (`DYLD_LIBRARY_PATH` unset, `LD_LIBRARY_PATH` unset), unprivileged user (`is_root: false`), macOS SIP enabled
- **Runtime C edits:** None (`runtime/` untouched; zero `Cargo.*` changes; zero personal paths; zero fake hardware passes).

## Real Host Defect Found & Fixed

During qualification, `apps/plugin_editor_demo/run_demo.sh` (**X10** C11 + Rust + Wasm multi-host demo) failed on macOS ARM64:

```text
apps/plugin_editor_demo/native_bench/c_policy_host.c:186:40: error: use of undeclared identifier 'O_NOFOLLOW'
apps/plugin_editor_demo/native_bench/c_policy_host.c:231:54: error: call to undeclared function 'mkdtemp'
apps/plugin_editor_demo/native_bench/c_policy_host.c:247:63: error: use of undeclared identifier 'O_NOFOLLOW'
```

- **Fix (`apps/plugin_editor_demo/native_bench/c_policy_host.c`, scope renewed via `swarm.py renew`):** added `#ifdef __APPLE__` / `#define _DARWIN_C_SOURCE` / `#endif` so `O_NOFOLLOW` and `mkdtemp` are properly exposed under `-std=c11` on macOS (matching Linux's existing `_GNU_SOURCE`). `run_demo.sh` now exits `0` end-to-end across C11, Rust (`#![forbid(unsafe_code)]`), and offline Wasm.

## Summary of Changes

1. **`bench/v010/q04/inventory.py`:** redacted 11-category host/device/toolchain inventory collector (`os`, `cpu`, `os_sdk`, `device`, `driver`, `browser`, `audio_host`, `runtime`, `profile`, `loader`, `privileges`) plus strict personal-path leak scanner (`scan_for_leaks`).
2. **`bench/v010/q04/receipts.py`:** canonical FIPS SHA-256-sealed per-platform receipt builder (`slime.q04.receipt.v1`) and fail-closed validator (`verify_receipt_bundle`) enforcing exact 29-target bijection against `crates/slime-llvm/src/targets/mod.rs` (via `tools/dist/target_descriptors.py`), duplicate-key rejection, leak rejection, status enum enforcement, host-gated `passed_on_hardware`, and emulator-gated `passed_in_emulator`.
3. **`bench/v010/q04/qualify.py`:** executes all host-supported qualification checks and writes `inventory.json`, `targets.json`, `checks.json`, `summary.json`, and 29 separate sealed `receipts/<target_id>.json` files (never faking absent hardware).
4. **`bench/v010/q04/test_q04_qualify.py`:** unit & negative-control suite proving inventory completeness, leak rejection, tampered SHA-256 rejection, invalid status rejection, spoofed non-host `passed_on_hardware` rejection, missing-`emulator` rejection, missing-receipt bijection rejection, and duplicate JSON key rejection.
5. **`apps/plugin_editor_demo/native_bench/c_policy_host.c`:** fixed Darwin `-std=c11` `_DARWIN_C_SOURCE` bug so X10's C11 host compiles and runs on macOS ARM64.

## Exact Commands and Observed Results

```sh
cargo build --locked --offline --release -p slime-cli
python3 -B bench/v010/q04/test_q04_qualify.py -v
python3 -B bench/v010/q04/qualify.py --slime "$SLIME_BIN" --out target/q04-receipts
```

- **`test_q04_qualify.py`:** `4/4 OK` (`1.213s`).
- **`qualify.py` (`core_checks_ok: true`, `26s`, exit `0`):**
  - `dist_unit_suite`: **PASS** (`tools/dist/test_{p08_dist,pack_archive,compare_toolchains,stage_compiler,x03_desktop_installers}.py` — `27/27 OK`).
  - `failed_install_and_repair` (live `tools/dist/install.sh` against local `file://` mirror, archive SHA-256 `6d7cf0b1661a0c1270444f423899d50823bdf26ff02fe416197f3c989087c18d1`): **PASS** — 1-byte tampered archive rejected (`rc=1`, no install written), wrong checksum filename rejected, clean repaired install succeeded (`rc=0`) and passed `slime test examples/01_hello_math.slime` (`rc=0`), overwrite of existing install refused (`overwrite_refused: true`).
  - `disconnected_launch_hidden_libs`: **PASS** — standalone `hello_q04` (`33,528 B` Mach-O ARM64) linked strictly against `["/usr/lib/libSystem.B.dylib"]` (`non_system_libs: []`) and exited `0` under `env -i` (all `PATH`/`HOME`/`DYLD_*`/`LIBRARY_PATH`/`CARGO_*` hidden).
  - `missing_devices_blocked`: **PASS** — `test_mobile_tools.py` `rc=0`, `store_check.py` `rc=0`, `slime_run_device.py --device ios-sim` blocked (`rc=2`), `--device android` blocked (`rc=2`).
  - `browser_offline_apps`: **PASS** — `apps/orbit/verify_x06.mjs` (`orbit` + `mini.html` `<3KB gz`, `rc=0`), `SLIME_REQUIRE_GPU=1 apps/fluid/verify.mjs` (`rc=0`).
  - `plugin_and_audio`: **PASS** — `apps/plugin_editor_demo/run_demo.sh` (`rc=0`, after `_DARWIN_C_SOURCE` fix), `slime check --offline apps/slime_audio_synth` (`rc=0`), `slime check --offline apps/slime_audio_fx` (`rc=0`).
  - `wasm_and_docker`: `orbit.wasm` valid (`739 B`, magic `\x00asm`); Docker daemon socket unavailable on host (`docker_linux_arm64_offline_ok: false`, honestly unrun).
  - `clang_freestanding_probes`: **`27/29` targets compiled** (`clang 23.1.8 --target=<triple> -ffreestanding -O2 -c`); skipped only planned `xtensa-esp32-none-elf` and `xtensa-esp32s3-none-elf`.

### 29-Target Separate Receipt Distribution (`target/q04-receipts/summary.json`)

| Status | Count | Targets |
| --- | ---: | --- |
| `passed_on_hardware` | `2` | `macos-arm64`, `wasm32-browser` |
| `cross_compiled_only` | `21` | `linux-{x86_64,arm64,riscv64,armv7}-{gnu,musl}`, `linux-riscv32-gnu`, `macos-x86_64`, `windows-x86_64-{msvc,gnu}`, `windows-arm64-msvc`, `freebsd-{x86_64,arm64}`, `riscv32-none-elf`, `thumbv{6m-none-eabi,7em-none-eabihf}`, `wasm32-wasi{p1,p2}`, `wasm64-unknown-unknown` |
| `blocked_missing_toolchain` | `6` | `android-{arm64,armv7,x86_64}`, `ios-arm64`, `xtensa-esp32{,s3}-none-elf` |

## Open / External Items (Honest Status)

- **External (`plan.json`):** `hardware: every device in the platform table` — only `macos-arm64` (Apple M5 Max Metal 4, CoreAudio, Chrome `159.0.8154.113`) and `wasm32-browser` ran on physical hardware here. Physical Linux (`x86_64`/`arm64`/`riscv64`/`armv7`), Windows (`x86_64`/`arm64`), macOS `x86_64`, FreeBSD, iPhone/iOS, Android, bare-metal MCU boards (`riscv32`/`thumb`), WASI runtimes, Xtensa ESP32/S3, and the clean-machine **no-developer-tools GUI walk** (type, paste, save, close, reopen, update, uninstall with screenshots/logs on clean Linux, macOS, and Windows machines) remain open.
- **Host notes:** Docker Desktop daemon socket was unavailable during the run; `safaridriver` Remote Automation is disabled; `A01`/`A03`/`A07`/`A10`/`A17`/`A18`/`A19`/`A20`/`A21`/`A22`/`A23`/`A25`/`A26` fleet-wide qualification gates belong to milestone/release runs (`Q09`/`Q10`).

## Addendum — Wave 2C (`v0.1.0/feat/w2c-s05-w03-b05-q04`)

- **Cross-OS host receipts (`bench/v010/q04/qualify.py`):** added `windows-x86_64-msvc` / `windows-arm64-msvc` host target IDs, `_host_receipt_metadata` (preserving `macos-arm64` metadata verbatim while adding Linux ALSA/PulseAudio/Vulkan and Windows WASAPI/D3D12 branches), `parse_ldd_non_system` / `parse_windows_non_system_dlls` for `_check_disconnected_launch`, and architecture-scoped `docker_linux_x86_64_offline_ok` alongside `docker_linux_arm64_offline_ok` (plus matching `linux-x86_64-gnu` emulator receipt branch).
- **Scripted GUI-walk runner (`bench/v010/q04/gui_walk.py`):** pure Python 3.9+ stdlib runner supporting `--mode web` (headless Chrome CDP `type -> paste -> save -> close -> reopen`, persistence check, zero JS errors, zero external requests, optional screenshot) and `--mode app` (clean-env launch stability / clean exit / terminate check, leak-scanned JSON output).
- **Verified (macOS `arm64`, exit `0`):**
  - `python3 -B bench/v010/q04/test_q04_qualify.py -v`: **6/6 OK** (live headless Chrome `type -> paste -> save -> close -> reopen`, app mode exit/hold/bad-exit/missing controls, cross-OS metadata & `ldd`/DLL parsers).
  - `python3 -B bench/v010/q04/qualify.py --slime <slime> --out <tmp> --skip-slow`: `core_checks_ok: true`, `29` receipts (`passed_on_hardware: 2`, `cross_compiled_only: 21`, `blocked_missing_toolchain: 6`).
- **Still open:** Physical Linux x86-64 / Windows x86-64 execution of `qualify.py` and OS-native GUI installer walks remain external hardware runs.
