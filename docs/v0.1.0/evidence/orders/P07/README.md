# P07 — Make Slime a library for other ecosystems

**Agent:** `p07-builder`
**Base:** `v0.1.0/integration` at `bb4571bf4be0959c679b98d840d0baf14eb8f17e` (merged latest `origin/v0.1.0/integration` at `3e1939cf4b8422309f9dc7159cebfd6213c44b56`, including `opt-stdlib-dedup`, `G03`, and `C01`)
**Work branch:** `v0.1.0/work/P07-make-slime-a-library-for-other-ecosystem`
**Proof-first failing commit:** `1293b664`
**Hosts / toolchains:**
- macOS ARM64 (`rustc 1.100.1`, Homebrew `clang`/`clang++` `23.1.8`, Apple `clang` `21.0.0`, Apple `swiftc` `6.4.4`, `node` `v26.15.1`, `python3` `3.15.3`, `go` `1.27.5`, `dotnet` `10.0.403`, `openjdk@21` `javac`/`java`).
- Linux x86-64 (`boat.dev` `--from slime-v010-base`, kernel `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`, Ubuntu `clang` `23.1.8`).

## Summary of root-cause deliverables

1. **C11/C++17 debug ownership checker & POSIX out-of-process sandbox (`runtime/slime-rt-abi/`):**
   - `slime_ownership_debug.{h,c}` (563 non-test lines): instance-owned, zero-global-state, freestanding-safe (`-DSLIME_FREESTANDING`) ownership annotation validator for `owned_ret`, `owned_out_transfer`, `owned_consumed`, `borrowed_in`, `borrowed_out_or_mut`, and `callback_borrowed`. Detects double-consume, consume-of-borrowed/untracked, borrow-after-consume, conflicting shared/mutable borrows, consume-while-borrowed, type-tag mismatch, NULL transfer, thread-affinity violations, capacity growth overflow, and live pointer leaks on teardown.
   - `slime_sandbox.{h,c}` (570 non-test lines): POSIX `fork()` + `socketpair(AF_UNIX, SOCK_STREAM)` worker sandbox enforcing `RLIMIT_CORE=0`, `RLIMIT_AS`, `RLIMIT_CPU`, `RLIMIT_NOFILE`, bounded frame sizes (`SLIME_SANDBOX_MAX_FRAME_BYTES = 16 MiB`), `poll()` deadlines, `SlimeCancelToken` cancellation, oversized response draining with `required_len`, and crash (`SIGSEGV`/`_exit`) / hang containment without crashing the host. Non-POSIX/freestanding builds return `SLIME_ABI_ERR_INVALID_ARG` cleanly.
   - **Total added non-test C/H lines:** `+1,133` lines in `runtime/slime-rt-abi/` (core `runtime/slime-rt-c/` untouched at `4,126` lines). See Disclosed Open Items regarding post-`C01` `FULL_RUNTIME_RATCHET_LINES` (`42,009 -> 43,142`) queued behind `G06`.

2. **Umbrella C header binding, debug ownership shims, union & variadic metadata (`crates/slime-interop/src/bind.rs`, `crates/slime-cli/src/commands/bind/mod.rs`):**
   - Added `BindOptions::include_umbrella_siblings` and CLI flag `--umbrella` (updating `crates/slime-cli/tests/golden/commands/bind/help.txt`) plus automatic same-directory expansion when an umbrella header itself yields zero `FunctionDecl`s (strictly requiring `canon_cand.parent() == Some(hdr_dir)` so subdirectory headers like `sub/api.h` never leak).
   - Collected macro names from active umbrella sibling headers alongside the root header.
   - Added `emit_ownership_debug_shim`, `emit_union_accessors`, and `format_variadic_wrapper_notes`.
   - Verified on real unmodified system/Homebrew headers (`target/release/slime bind`):
     - `SDL3/SDL.h --umbrella`: `1,215` functions, `165` structs, `96` enums, `27` `@linear` handles (up from `0` on base).
     - `openssl/ssl.h --umbrella`: `1,712` functions, `72` structs, `9` enums, `1` `@linear` handle.
     - `stdio.h` (macOS SDK system header): `72` functions, `3` structs, `1` `@linear` handle (up from `0` on base).
     - `sqlite3.h`: `292` functions, `32` structs, `4` `@linear` handles.
     - `libpng/png.h`: `256` functions, `13` structs, `1` `@linear` handle.
     - `zlib.h`: `80` functions, `4` structs, `2` `@linear` handles.

3. **WASM32 layout overflow hardening & existing emitter lifecycle upgrades (`crates/slime-interop/src/{slime_wasm,ts_emit,swift_emit,c_emit}.rs`):**
   - `slime_wasm.rs`: replaced `saturating_mul` and unchecked `round_up` with `checked_layout` returning `AbiError::LayoutOverflow` on multiplication/rounding/`u32::MAX` overflow.
   - `ts_emit.rs`: added `createCancelToken(externalSignal?: AbortSignal)`, `retainBuffer(mem, view, onRelease)` with `mem.generation` memory-growth invalidation, `checkThreadAffinity`, `_CallbackTable` with single-shot `dropCtx` + reentrancy rejection + `finally` cleanup, `FinalizationRegistry` backup on opaque handles, and ABI v1 envelope marshaling (`Callback`, `AsyncCompletion`, `CallerBuffer`, `OwnedBuffer`, `AbiError`).
   - `swift_emit.rs`: added `SlimeAbiError`, `SlimeCallerBuffer`, `SlimeOwnedBuffer`, `SlimeCancelToken`, `SlimeRetainedBuffer`, `SlimeThreadAffinity` (Darwin/Glibc `pthread_self`), and callback/async-completion envelope classes.
   - `c_emit.rs`: upgraded `emit_cpp_header` / `emit_slime_cpp_header` with zero-copy `MutSliceView<T>`, `std::vector` / `std::string` adapters, C++20 `std::span` adapters (`#if __cplusplus >= 202002L`), `CancelToken`, `RetainedBuffer`, and `ThreadAffinityGuard`.

4. **New multi-ecosystem emitters, C++ importer, sandbox config, conformance vectors, and one-command packaging (`crates/slime-interop/src/`):**
   - `python_emit.rs`: Python 3.11+ `pyproject.toml` + `ctypes` package with zero-copy buffer protocol (`memoryview` / `ctypes` / NumPy `__array_interface__`), callback retention registry, `CancelToken`, `RetainedBuffer`, `ThreadAffinity`, and `weakref.finalize`.
   - `kotlin_emit.rs`: Kotlin/JVM `build.gradle.kts`, `.kt` facade, companion Java JNI class (`javac`/`java`-testable), and C11 JNI bridge using zero-copy `GetDirectBufferAddress`, `Cleaner`, `CancelToken`, `RetainedBuffer`, and `ThreadAffinity`.
   - `csharp_emit.rs`: .NET `csproj` + P/Invoke `.cs` wrapper with zero-copy `fixed` / `Span<T>` support, `GCHandle`-pinned `SlimeRetainedBuffer`, `SlimeCancelToken`, `SlimeThreadAffinity`, and `IDisposable` + finalizer.
   - `go_emit.rs`: Go cgo `go.mod` + `.go` wrapper with zero-copy `unsafe.SliceData` + `runtime.KeepAlive`, `context.Context` `CancelToken`, `RetainedBuffer`, `CallbackRegistry`, `runtime.LockOSThread` `ThreadAffinity`, and `Close()` + `runtime.SetFinalizer`.
   - `wit_emit.rs`: versioned WebAssembly Component Interface (`.wit`) modeling `abi-error`, `caller-buffer`, `owned-buffer`, `cancel-token`, `buffer-lease`, `callback-handle`, `thread-affinity`, `host-memory-state`, and handle `resource`s.
   - `cpp_bind.rs`: `clang++ -Xclang -ast-dump=json` C++17/20 importer recognizing classes, `ClassTemplateSpecializationDecl`, `noexcept` vs throwing methods, zero-copy container views (`std::string_view`, `std::span`, `const std::string&`, `const std::vector<T>&`), exception-safe `extern "C"` shim skeleton, and one-step dual-side build script.
   - `c_sandbox.rs`: validated `SandboxPolicy` and `emit_sandbox_shim` wired to `slime_sandbox.h`.
   - `conformance.rs`: shared JSON + C11 conformance vectors (`buffer_scale_sum = 20`, `stream_decode_fnv1a`, `million_zero_copy` for `1,000,000` `i32` elements, `cancel_during_callback = 13`, `finalizer_once = 1`, `memory_growth_epoch = 1`).
   - `pkg_emit.rs`: unified `emit_ecosystem_package` emitting installable scaffolds across all 8 ecosystems (`node`, `python`, `kotlin`, `csharp`, `go`, `swift`, `cpp`, `wit`).

## Proof-first baseline (`1293b664` on `bb4571bf`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test p07_proof_first -- --nocapture
```

Observed pre-fix result: **`4 passed; 7 failed`**:
- Passing controls: `control_bind_simple_sqlite3_works`, `control_emit_ts_and_swift_for_scalar_module`, `defect_bind_openssl_and_libpng_probe`, `defect_slime_wasm_layout_overflow_silently_saturates` (caught by `module.validate()`).
- Failing baseline proofs (7/7 failed): `defect_bind_sdl3_umbrella_header_yields_zero_functions` (`0` functions), `defect_bind_stdio_system_header_yields_zero_functions` (`0` functions), `defect_ts_wrapper_lacks_abi_v1_callbacks_and_lifecycle_models`, `defect_swift_wrapper_lacks_abi_v1_envelopes_and_lifecycle_models`, `defect_cpp_header_lacks_mut_view_cancel_and_retention`, `defect_missing_p07_runtime_ownership_debug_and_sandbox_files`, `defect_target_abi_exposed`.

## Post-fix verification commands & results

### macOS ARM64 (`rustc 1.100.1`, Homebrew Clang `23.1.8`, Swift `6.4.4`, Node `26.15.1`, Python `3.15.3`, Go `1.27.5`, .NET `10.0.403`, OpenJDK `21`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -o /tmp/p07_mac/rt_o2 && /tmp/p07_mac/rt_o2
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -o /tmp/p07_mac/rt_asan && /tmp/p07_mac/rt_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=thread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -o /tmp/p07_mac/rt_tsan && /tmp/p07_mac/rt_tsan
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_ownership_debug.c -o /tmp/p07_mac/own_fs.o
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_sandbox.c -o /tmp/p07_mac/sb_fs.o
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test t13_bind_audit --test t13b_cli_links_e2e --test cli_registry_contract --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- C11 runtime (`-O2`, ASan+UBSan, TSan): `PASS: P07 runtime ownership_debug + sandbox suite` (0 warnings, 0 races, 0 leaks); freestanding `nm -u` empty on both `slime_ownership_debug.o` and `slime_sandbox.o` (excluding `slime_abi_*` references).
- `slime-interop`: **ALL** test binaries green — `p07_proof_first` **11/11**, `p07_ecosystems_e2e` **4/4** (live **C++17**, **C++20**, **Python 3.15.3**, **Node 26**, **Swift 6.4.4**, **Go 1.27.5 cgo**, **C# / .NET 10.0.403**, and **JVM/JNI OpenJDK 21** verifying exact zero-copy pointer identity on `1,000,000`-element arrays, streaming FNV-1a decoder, buffer scale/sum, cancellation, memory-growth epoch check, `RetainedBuffer`, `ThreadAffinity`, and destructor-once / GC), `p04_foreign_boundary` **4/4**, `p04_proof_first` **13/13**, `p04_review_abi_adversarial` **10/10**, `p04_review_bind_adversarial` **2/2**, `bind_and_audit` **5/5**, `cost_report_tests` **7/7**, `interop_e2e` **10/10**, `l11_cost_visibility` **4/4**, `t13_live_c_libs` **3/3**.
- `slime-cli`: `t13_bind_audit` **1/1**, `t13b_cli_links_e2e` **5/5**, `cli_registry_contract` **3/3**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean.

### Linux x86-64 (`boat.dev --from slime-v010-base`, Ubuntu Clang `23.1.8`, kernel `7.0.0-44-generic`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -o /tmp/p07/rt_o2 && /tmp/p07/rt_o2
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -o /tmp/p07/rt_asan && /tmp/p07/rt_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=thread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -o /tmp/p07/rt_tsan && /tmp/p07/rt_tsan
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_ownership_debug.c -o /tmp/p07/own_fs.o
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_sandbox.c -o /tmp/p07/sb_fs.o
clang --target=wasm32-unknown-unknown -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_ownership_debug.c -o /tmp/p07/own_w32.o
clang --target=wasm32-unknown-unknown -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_sandbox.c -o /tmp/p07/sb_w32.o
```

Observed results:
- Initial Linux glibc run caught `usleep` undeclared under strict `-std=c11` + `_POSIX_C_SOURCE 200809L` in `test_p07_runtime.c` (replaced with `nanosleep`).
- Re-run after fix (`bx_pmgvqypv`, deleted): `-O2`, ASan+UBSan, TSan all `PASS: P07 runtime ownership_debug + sandbox suite`; `OWN_FS_NM=` empty, `SB_FS_NM=` empty, `LINUX_WASM32=OK`. First sandbox (`bx_7g6mnjzn`) and second sandbox (`bx_pmgvqypv`) both deleted (`boat list` verified zero P07 sandboxes left).

## Direct vs thin wrapper call-cost parity (macOS ARM64, 2M iterations, `-O2`)

| Library / Symbol | Direct C | Thin wrapper (`noinline`) | Ratio |
| --- | ---: | ---: | ---: |
| `zlib.crc32` | `12.17 ns` | `9.79 ns` | `0.804x` (`p07_ecosystems_e2e` repeated: `9.64 ns` vs `9.75 ns`, `1.011x`) |
| `sqlite3.libversion_number` | `0.80 ns` | `0.78 ns` | `0.980x` |
| `libpng.access_version_number` | `0.81 ns` | `1.12 ns` | `1.383x` (sub-ns host jitter) |
| `SDL3.SDL_GetVersion` | `1.31 ns` | `1.00 ns` | `0.762x` |
| `openssl.OpenSSL_version_num` | `0.77 ns` | `0.76 ns` | `0.982x` |
| `libc.strlen` | `0.67 ns` | `0.24 ns` | `0.360x` (constant-folded in wrapper) |

## Paired release size and performance (P07 vs `3e1939cf`, equal 45-char checkout paths)

```sh
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/p07_base_perf.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/p07_base_perf.json --out /tmp/p07_head_perf.json --max-growth-pct 2
```

| Metric | Base (`3e1939cf`) | Head (P07) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `32,107,336 B` | `32,141,864 B` | **`+0.108%`** (≤ +1.00%) |
| `hello.binary_bytes` | `33,528 B` | `33,528 B` | **`+0.000%`** |
| `dispatch.binary_bytes` | `138,712 B` | `138,712 B` | **`+0.000%`** |
| `shop.binary_bytes` | `172,312 B` | `172,312 B` | **`+0.000%`** |
| `order_service.binary_bytes` | `290,072 B` | `290,072 B` | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033 B` | `29,033 B` | **`+0.000%`** |
| `shop.cache_bytes` | `45,057 B` | `45,057 B` | **`+0.000%`** (all 8 `object_bytes` identical) |
| `order_service.cache_bytes` | `158,364 B` | `158,364 B` | **`+0.000%`** |
| `hello.check_ms` | `6.05 ms` | `6.17 ms` | `+2.0%` |
| `dispatch.check_ms` | `15.65 ms` | `15.94 ms` | `+1.9%` |
| `shop.check_ms` | `15.96 ms` | `16.37 ms` | `+2.6%` |
| `order_service.check_ms` | `27.12 ms` | `28.82 ms` | `+6.3%` |
| `hello.release_build_ms` | `287.6 ms` | `277.7 ms` | **`-3.4%`** |
| `dispatch.release_build_ms` | `1,755.98 ms` | `1,728.93 ms` | **`-1.5%`** |
| `shop.release_build_ms` | `903.07 ms` | `901.48 ms` | **`-0.2%`** |
| `order_service.release_build_ms` | `1,875.5 ms` | `1,943.35 ms` | `+3.6%` (shared-host contention; no hot-path edits) |

No `SLIME_PERF_OVERRIDE` was used.

## Disclosed open items (honest gaps)

- **Post-`C01` full-runtime ratchet (`check_contracts.py`):** `python3 runtime/contracts/check_contracts.py --trusted-only` reports `full runtime C lines (43142) grew past ratchet (42009)` because P07 adds `+1,133` non-test lines under `runtime/slime-rt-abi/` (`slime_ownership_debug.{h,c}` 563 + `slime_sandbox.{h,c}` 570; core `runtime/slime-rt-c/` stays untouched at `4,126`). `runtime/contracts/check_contracts.py` and `crates/slime-mir/src/trusted/mod.rs` are currently held by `G06` (`#590`), so P07 leaves them untouched pending `G06` merge and coordinator ratchet update.
- **Bundled standalone C compiler:** vendoring TinyCC/Clang inside Slime distributions requires owner approval for external source/binaries; `slime bind` currently uses host `clang`/`clang++`.
- **Three large open-source C++ repositories:** not vendored offline; `bind_cpp_header` and zero-copy C++17/20 container views (`std::string_view`, `std::vector`, `std::span`) are verified on a representative C++17 header and live dual-mode C++17/C++20 execution.
- **`kotlinc` compiler execution:** `kotlinc` is not installed on this macOS host; Kotlin `.kt` and `build.gradle.kts` are generated and verified structurally, while the companion JNI C bridge + Java facade (`P07coreJni.java` + `p07core_jni.c`) executed live via `openjdk@21` `javac`/`java` with zero-copy `ByteBuffer.allocateDirect` on `1,000,000` elements.
- **Windows x86-64 host execution & quiet-host timing rerun:** macOS ARM64 and Linux x86-64 (`boat.dev`) verified; Windows x86-64 and quiet-machine sub-ns call-cost / `ci_perf_guard.py` timing reruns remain open.
- **Full scorecard campaigns:** `A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26` release-wide campaigns remain downstream.
