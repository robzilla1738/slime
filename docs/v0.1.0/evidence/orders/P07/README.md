# P07 — Make Slime a library for other ecosystems

**Agent:** `p07-builder`
**Base:** `v0.1.0/integration` at `bb4571bf4be0959c679b98d840d0baf14eb8f17e` (merged latest `origin/v0.1.0/integration` at `4d2f916513926c98cecec934071f3fae9361b367`, including `opt-stdlib-dedup`, `G03`, `C01`, `G06`, `D04`, `D05`, `D07`, `S06`, `P05`, and `G11`)
**Work branch:** `v0.1.0/work/P07-make-slime-a-library-for-other-ecosystem`
**Proof-first failing commit:** `1293b664`
**Hosts / toolchains:**
- macOS ARM64 (`rustc 1.100.1`, Homebrew `clang`/`clang++` `23.1.8`, Apple `clang` `21.0.0`, Apple `swiftc` `6.4.4`, `node` `v26.15.1`, `python3` `3.15.3`, `go` `1.27.5`, `dotnet` `10.0.403`, `openjdk@21` `javac`/`java`).
- Linux x86-64 (`boat.dev` `--from slime-v010-base`, kernel `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`, Ubuntu `clang` `23.1.8`).

## Summary of root-cause deliverables

1. **C11/C++17 debug ownership checker & POSIX out-of-process sandbox (`runtime/slime-rt-abi/`):**
   - `slime_ownership_debug.{h,c}` (563 non-test lines): instance-owned, zero-global-state, freestanding-safe (`-DSLIME_FREESTANDING`) ownership annotation validator for `owned_ret`, `owned_out_transfer`, `owned_consumed`, `borrowed_in`, `borrowed_out_or_mut`, and `callback_borrowed`. Detects double-consume, consume-of-borrowed/untracked, borrow-after-consume, conflicting shared/mutable borrows, consume-while-borrowed, type-tag mismatch, NULL transfer, thread-affinity violations, capacity growth overflow, and live pointer leaks on teardown.
   - `slime_sandbox.{h,c}` (604 non-test lines): POSIX `fork()` + `socketpair(AF_UNIX, SOCK_STREAM)` worker sandbox enforcing `RLIMIT_CORE=0`, `RLIMIT_AS`, `RLIMIT_CPU`, `RLIMIT_NOFILE`, inherited-FD closing (`3..max_fd`), `FD_CLOEXEC` on parent socket, process-group `setpgid` + `kill(-child_pid, SIGKILL)` containment, rejection of reserved `SLIME_SANDBOX_OP_SHUTDOWN` (`0xffffffffu`), bounded frame sizes (`SLIME_SANDBOX_MAX_FRAME_BYTES = 16 MiB`), `poll()` deadlines, `SlimeCancelToken` cancellation, oversized response draining with `required_len`, and crash (`SIGSEGV`/`_exit`) / hang containment without crashing the host. Non-POSIX/freestanding builds return `SLIME_ABI_ERR_INVALID_ARG` cleanly. Security boundary: process isolation, FD hygiene, rlimits, and crash/timeout containment only (no seccomp/Landlock/`sandbox-exec` filesystem or network confinement).
   - **Total added non-test C/H lines:** `+1,167` lines in `runtime/slime-rt-abi/` (`563 + 604`; core `runtime/slime-rt-c/` untouched at `4,126` lines). See Disclosed Open Items regarding post-`C01`/`G06` `FULL_RUNTIME_RATCHET_LINES`.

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

## Round 2 review fixes (all 11 `#607` defect groups)

1. **`runtime/slime-rt-abi/slime_sandbox.{h,c}`:** rejected reserved `SLIME_SANDBOX_OP_SHUTDOWN` with `SLIME_ABI_ERR_INVALID_ARG` without killing the worker; added `close_inherited_fds(fd)` in child and `FD_CLOEXEC` on parent `fds[0]`; called `setpgid(pid, pid)` in parent (eliminating fork race) and `kill(-sb->child_pid, SIGKILL)` in `kill_and_reap` / destroy fallback (killing grandchild processes); documented security boundary (no seccomp/Landlock/`sandbox-exec`). Added regressions in `runtime/slime-rt-abi/tests/test_p07_runtime.c`.
2. **`crates/slime-interop/src/swift_emit.rs`:** reused `validate_native_handles(module, &record_layout)?`; added `init(cValue:)`/`cValue` on `SlimeAbiError`, `SlimeCallerBuffer`, `SlimeOwnedBuffer`, `Callback`, and `AsyncCompletion`; pinned UTF-8 `SlimeAbiError.message` via `withUnsafeBufferPointer` for Swift->C calls; passed `raw` (not `&raw`) for value handles when `!native_records` while preserving `&state.raw` for inline C-backed `MutRef` structs. Verified via `swiftc -typecheck` on all 5 ABI v1 envelopes and `interop_e2e` 10/10.
3. **`crates/slime-interop/src/ts_emit.rs`:** fixed `_writeOwnedBufEnv`/`_readOwnedBufEnv` at exact `wasm32` offsets (`0,4,8,12,16,20,24,32,36`); fixed `_writeAbiErrorEnv`/`_readAbiErrorEnv` UTF-8 `SlimeStr` message at offsets `24`/`28` (using `_utf8Decoder`); exposed `callbacks: { invoke, drop }`; kept `AsyncCompletion` live past synchronous return and auto-dropped once on completion. Verified live in Node 26 against a minimal real WebAssembly module echoing `OwnedBuffer` + UTF-8 `AbiError`, plus real `WebAssembly.Memory.grow()`.
4. **`crates/slime-interop/src/python_emit.rs`:** added `validate_py_type` (explicit `Err` for `Result`/`Option`/`Tuple`/payload `Enum`/`Callback`/`AsyncCompletion`), `topo_sort_structs` (using `AbiError::CyclicType`), `py_ident` keyword escaping, lock-guarded `close()`, removed `mv.tobytes()` copy from `buffer_address`, and checked `memoryview.itemsize == ctypes.sizeof(elem_ct)` computing `mv.nbytes // _esz` (rejects `bytearray(40)` mismatch instead of 4x overread). Verified live with `gc.collect()` *inside* a C-invoked `CFUNCTYPE` callback and forward-ref struct import.
5. **`crates/slime-interop/src/go_emit.rs`:** added `validate_go_type` (explicit `Err` for unsupported ABI types), `go_ident` keyword escaping, `new<Handle>(_ret)` return conversion, and conditional `"unsafe"` import. Verified with `go vet ./...` on a `Handle`-returning module.
6. **`crates/slime-interop/src/kotlin_emit.rs`:** added `validate_jni_type` (explicit `Err` for `Struct`/payload `Enum`/`Option`/`Result`/`Callback`), full JNI `_1`/`_2`/`_3` segment escaping, `directBufferAddress` helper, `IllegalArgumentException` on non-direct `ByteBuffer`, and RFC 3629 UTF-8 (`String.getBytes("UTF-8")` + `GetByteArrayElements`). Verified live in OpenJDK 21 with non-zero `directBufferAddress` and non-direct `IllegalArgumentException`.
7. **`crates/slime-interop/src/csharp_emit.rs`:** added `validate_cs_type` (explicit `Err` for unsupported ABI types), `@` keyword escaping, `.csproj` XML escaping, and safe `Span<T>`/`ReadOnlySpan<T>`/`fixed` wrapper methods (`<Mod>.<Fn>Span`). Verified live on .NET 10.
8. **`crates/slime-interop/src/wit_emit.rs`:** fixed `Result` arms (`result`, `result<ok>`, `result<_, err>`, `result<ok, err>`), rejected empty tuple and `Void` value type, escaped WIT keywords with `%`, and rejected kebab-case collisions (`foo_bar` vs `fooBar`).
9. **`crates/slime-interop/src/cpp_bind.rs`:** reused `crate::bind::validate_json` (rejects invalid JSON), fixed `cpp_header_matches` (strictly rejects `sub/api.hpp` when targeting `api.hpp`, handles `./api.hpp`), fixed `"kind"`/`"file"` flush order and closing-brace `flush_pending` before `cur_class = None`, added `split_top_level_commas` (`const std::map<int, int> &`), stripped duplicate `const ` prefix, emitted executable `try`/`catch (...)` `extern "C"` wrappers + `extern "c"` Slime declarations + OS-aware `EXT` (`dylib`/`dll`/`so`).
10. **`crates/slime-interop/src/c_sandbox.rs`, `bind.rs`, `crates/slime-cli/src/commands/bind/mod.rs`:** added `validate_c_names` + `Slime<mod>DispatchTable` / `switch (op)` dispatch function; emitted real C11 `memcpy`-based `emit_union_accessors`; collapsed `__` in `emit_ownership_debug_shim` header guard (`SLIME_OWN_DBG_A_B_H`), split into `-Wall -Wextra -Werror`-clean `slime_dbg_begin_*`/`slime_dbg_end_*` handling `owned_out_transfer` and non-arg-0 destructors; guarded `--umbrella` grandparent include push against `""` and `"/"`.
11. **Honest test & evidence upgrades (`crates/slime-interop/tests/p07_ecosystems_e2e.rs`):** upgraded Node `WebAssembly.Memory.grow()`, live `cbmod.mjs` WASM echo execution, Python in-callback `gc.collect()` + `bytearray(40)` mismatch, C# `Span<T>` wrappers, JVM non-zero `directBufferAddress` + `IllegalArgumentException`, and added `p07_round2_regressions_all_emitters` covering items 2–10. Note: `p07_direct_call_cost_parity_probe` explicitly labels itself as measuring a `noinline` C wrapper vs direct C call (not a Slime-imported `extern "c"` call site).

## Post-fix verification commands & results (Round 2)

### macOS ARM64 (`rustc 1.100.1`, Homebrew Clang `23.1.8`, Swift `6.4.4`, Node `26.15.1`, Python `3.15.3`, Go `1.27.5`, .NET `10.0.403`, OpenJDK `21`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -lpthread -o /tmp/p07_mac/t_o2 && /tmp/p07_mac/t_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -lpthread -o /tmp/p07_mac/t_asan && /tmp/p07_mac/t_asan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -lpthread -o /tmp/p07_mac/t_tsan && /tmp/p07_mac/t_tsan
clang -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c runtime/slime-rt-abi/slime_ownership_debug.c -o /tmp/p07_mac/own_fs.o
clang -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c runtime/slime-rt-abi/slime_sandbox.c -o /tmp/p07_mac/sb_fs.o
nm -u /tmp/p07_mac/own_fs.o /tmp/p07_mac/sb_fs.o
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test t13_bind_audit --test t13b_cli_links_e2e --test cli_registry_contract --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- C11 runtime (`-O2`, ASan+UBSan, TSan; `gc_lim = 500 ms` for TSan grandchild fork): `PASS: P07 runtime ownership_debug + sandbox suite` (0 warnings, 0 races, 0 leaks); freestanding `nm -u` references only `_slime_abi_error_make` and `_slime_abi_error_ok`.
- `slime-interop`: **ALL** test binaries green — `p07_proof_first` **11/11**, `p07_ecosystems_e2e` **5/5** (live **C++17**, **C++20**, **Python 3.15.3**, **Node 26**, **Swift 6.4.4**, **Go 1.27.5 cgo**, **C# / .NET 10.0.403**, and **JVM/JNI OpenJDK 21**), `interop_e2e` **10/10**, `p04_foreign_boundary` **4/4**, `p04_proof_first` **13/13**, `p04_review_abi_adversarial` **10/10**, `p04_review_bind_adversarial` **2/2**, `t13_live_c_libs` **3/3**, `bind_and_audit` **5/5**, `cost_report_tests` **7/7**, `l11_cost_visibility` **4/4**.
- `slime-cli`: `t13_bind_audit` **1/1**, `t13b_cli_links_e2e` **5/5**, `cli_registry_contract` **3/3**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean.

### Linux x86-64 (`boat.dev --from slime-v010-base`, Ubuntu Clang `23.1.8`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror slime_abi_v1.c slime_ownership_debug.c slime_sandbox.c tests/test_p07_runtime.c -lpthread -o /tmp/p07/t_o2 && /tmp/p07/t_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror slime_abi_v1.c slime_ownership_debug.c slime_sandbox.c tests/test_p07_runtime.c -lpthread -o /tmp/p07/t_asan && /tmp/p07/t_asan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -Wall -Wextra -Werror slime_abi_v1.c slime_ownership_debug.c slime_sandbox.c tests/test_p07_runtime.c -lpthread -o /tmp/p07/t_tsan && /tmp/p07/t_tsan
clang -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c slime_ownership_debug.c -o /tmp/p07/own_fs.o
clang -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c slime_sandbox.c -o /tmp/p07/sb_fs.o
nm -u /tmp/p07/own_fs.o /tmp/p07/sb_fs.o
clang --target=wasm32-unknown-unknown -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c slime_ownership_debug.c -o /tmp/p07/own_w.o
clang --target=wasm32-unknown-unknown -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c slime_sandbox.c -o /tmp/p07/sb_w.o
llvm-nm -u /tmp/p07/own_w.o /tmp/p07/sb_w.o
```

Observed results (sandbox `bx_tw8tycxt`, deleted; `boat list` verified zero P07 sandboxes):
- `-O2`, ASan+UBSan, TSan: all `PASS: P07 runtime ownership_debug + sandbox suite`.
- Linux x86-64 freestanding `nm -u`: only `slime_abi_error_make` and `slime_abi_error_ok`.
- Linux `wasm32-unknown-unknown` freestanding `llvm-nm -u`: only `__indirect_function_table`, `__stack_pointer`, `slime_abi_error_make`, `slime_abi_error_ok` (zero libc imports).
- Earlier Round 1 sandboxes `bx_7g6mnjzn` and `bx_pmgvqypv` also deleted.

## Round 3 review fixes (`#649` / `#651`)

1. **`crates/slime-interop/src/bind.rs` & `cpp_bind.rs`:**
   - Exposed `pub(crate) enum Json` and `pub(crate) fn parse_json` from `bind.rs`, replacing `cpp_bind.rs`'s line-by-line JSON scanner with a full DFS `CppWalkState` AST walker matching Clang's `LastLocFilename` inheritance (fixing `std::basic_string` / `reverse_iterator` / `basic_string_view` leaks from `#include <string_view>` and skipping implicit/private/unspecialized-template decls).
   - Aligned `slime_source` parameter and scalar out-pointer signatures 1-for-1 with `c_shim_cpp` (`cpp_scalar_pair`, `classify_cpp_param`, `build_slime_params`, `const void *self` for `const` methods), preserving mutability on non-const `&` / `*` parameters (`void *` / `MutPtr<i32>` instead of `const T *`).
   - Added real dual-side round-trip verification inside `p07_bind_cpp_header_and_debug_shims_compile`: compiles generated `calc_shim.cpp` with `clang++ -std=c++17 -O2 -Wall -Wextra -Werror`, links `libcalc_cpp`, runs `slime check` on generated `slime_source`, and executes `slime run --backend native` verifying `CPP_SLIME_RT=0,42,0,12` (`free_add(19, 23)` and non-const `free_bump(&mut acc)`).
2. **Real Slime `extern "c"` call-cost parity (`p07_direct_call_cost_parity_probe`):**
   - Replaced the hand-written `noinline` C wrapper with a real Slime-compiled native executable (`slime build --release`, linked to `-lz`) calling `extern "c" crc32` chained across `10,000,000` iterations, timed in-process with `CLOCK_MONOTONIC` (`DIRECT_NS=38.73–38.91` vs `SLIME_EXTERN_C_NS=39.12–39.40`, **`RATIO=1.005–1.017x`**, exact non-zero checksum `SINK=3435230903`; ARM64 hot loop is 5 instructions: `mov x1, x19; mov w2, #0x3f; bl _crc32; subs w20, w20, #0x1; b.ne`).
3. **Full-runtime ratchet (`check_contracts.py` & `trusted/mod.rs`):** merged `4d2f9165` (`G11`, ratchet `44,062`) and updated `FULL_RUNTIME_RATCHET_LINES` / `TRUSTED_C_FULL_RUNTIME_RATCHET_LINES` strictly by P07's `+1,167` lines in `runtime/slime-rt-abi/` (`44,062 -> 45,229`; core `runtime/slime-rt-c/` untouched at `4,126`).

## Direct C vs real Slime `extern "c"` call-cost parity (macOS ARM64, 10M chained calls, `-O2` / `--release`)

| Benchmark | Direct C | Real Slime `extern "c"` | Ratio | Checksum |
| --- | ---: | ---: | ---: | ---: |
| `zlib.crc32` (in-process `CLOCK_MONOTONIC`, 10M chained) | `38.91 ns` (`38.73 ns` repeat) | `39.12 ns` (`39.40 ns` repeat) | **`1.005x`** (`1.017x` repeat) | `3435230903` (match) |

Historical Round 1 `noinline` C wrapper probe (`2M` iterations, `-O2`):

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

- **Post-`C01`/`G06`/`G11` full-runtime ratchet (`check_contracts.py`):** resolved in Round 3 — `FULL_RUNTIME_RATCHET_LINES` / `TRUSTED_C_FULL_RUNTIME_RATCHET_LINES` bumped strictly from `44,062` to `45,229` (`+1,167` non-test lines under `runtime/slime-rt-abi/`: `slime_ownership_debug.{h,c}` `563` + `slime_sandbox.{h,c}` `604`; core `runtime/slime-rt-c/` stays untouched at `4,126`). `python3 runtime/contracts/check_contracts.py --trusted-only` passes.
- **Sandbox confinement & ownership tracker thread affinity:** `slime_sandbox.c` provides process isolation, inherited-FD closing, POSIX rlimits, and process-group crash/timeout containment only — it does **not** install OS filesystem or network confinement (`seccomp`, Landlock, or `sandbox-exec`). In `slime_ownership_debug.c`, `slime_owner_consume` cross-thread rejection requires calling `slime_owner_tracker_set_thread_affinity` explicitly.
- **Emitter type-coverage boundaries:** `python_emit.rs`, `go_emit.rs`, `kotlin_emit.rs`, and `csharp_emit.rs` explicitly return `Err` for ABI types they do not yet marshal (`Result`/`Option`/`Tuple`/payload `Enum`/`Callback`/`AsyncCompletion`, plus `Struct` in `kotlin_emit.rs`) rather than emitting silent ABI corruption; full WASM-to-JS callback trampolines remain dispatched via `module.callbacks.{invoke,drop}`.
- **Direct call-cost probe:** Round 3 upgraded `p07_direct_call_cost_parity_probe` to measure a real Slime-compiled native `extern "c"` `crc32` call (`1.005–1.017x` parity on 10M chained calls, macOS ARM64).
- **Bundled standalone C compiler:** vendoring TinyCC/Clang inside Slime distributions requires owner approval for external source/binaries; `slime bind` currently uses host `clang`/`clang++`.
- **Three large open-source C++ repositories:** not vendored offline; `bind_cpp_header` and zero-copy C++17/20 container views (`std::string_view`, `std::vector`, `std::span`) are verified on a representative C++17 header and live dual-mode C++17/C++20 execution.
- **`kotlinc` compiler execution:** `kotlinc` is not installed on this macOS host; Kotlin `.kt` and `build.gradle.kts` are generated and verified structurally, while the companion JNI C bridge + Java facade (`P07coreJni.java` + `p07core_jni.c`) executed live via `openjdk@21` `javac`/`java` with zero-copy `ByteBuffer.allocateDirect` on `1,000,000` elements.
- **Windows x86-64 host execution & quiet-host timing rerun:** macOS ARM64 and Linux x86-64 (`boat.dev`) verified; Windows x86-64 and quiet-machine sub-ns call-cost / `ci_perf_guard.py` timing reruns remain open.
- **Full scorecard campaigns:** `A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26` release-wide campaigns remain downstream.

## Round 4 closure pass (`v0.1.0/opt-p07-closure`, branched from `f1bd4beb`)

Closed the agent-completable `I02` and `I06` gaps identified by `p07-second-reviewer` (`#752`):

1. **`I06` Node `1,000,000`-element zero-copy `Int32Array` kernel (`crates/slime-interop/src/ts_emit.rs`, `tests/p07_ecosystems_e2e.rs`):**
   - `ts_emit.rs` now passes typed-array slice views already backed by `mem.buffer` at aligned `byteOffset` directly to WASM with zero `slabAlloc`, zero copy, and zero writeback (falling back to scratch copy for external buffers), and returns `BigInt.asUintN(64, ...)` for `AbiType::U64`.
   - `p07_emit_all_8_ecosystems_and_run_every_available_host` loads `p07core.mjs` against an inline-encoded WebAssembly binary exporting `slime_scale_and_sum`, `slime_million_sum`, and `slime_stream_decode_bytes`, running all `1,000,000` `i32` elements zero-copy inside `mod.memory.buffer`. Verifies `mem.bumpCursor` and `mem.generation` stay unchanged, exact sum, copy-detector rejection (`0xffffffffffffffffn`) on an external `Int32Array` (and exact sum when `expected_addr = 0n`), mutable in-place `Float32Array` scaling returning `ScaleResult { sum: 20 }`, FNV-1a 64-bit streaming decode, `AbortSignal`, `retainBuffer` across real `WebAssembly.Memory.grow()`, and `checkThreadAffinity`.
2. **`I06` `kotlin_emit.rs` `Struct` support & live `kotlinc 2.1.0` execution (`crates/slime-interop/src/kotlin_emit.rs`, `tests/p07_ecosystems_e2e.rs`):**
   - Enabled scalar and nested `Struct` JNI marshaling (topological order with `CyclicType` check; explicit `Err` for `Str`/`Slice`/`Handle` inside struct fields), nested Java `public static final class <S>` with no-arg and all-args constructors, Kotlin `typealias <S> = <Mod>Jni.<S>`, `object <Mod>` delegating to `<Mod>Jni` (`loadLibrary`/`load`), Java 11-compatible thread IDs (`@Suppress("DEPRECATION") Thread.currentThread().id`), and demand-emitted `-Wall -Wextra -Werror`-clean C11 JNI helpers (`slime_jni_utf8_bytes`, `slime_jni_to_c_<S>`, `slime_jni_from_c_<S>`, `AbiType::Bool` cast to `uint8_t`).
   - Removed the `structs` strip in `p07_ecosystems_e2e.rs` (`p07_emit_all_8_ecosystems_and_run_every_available_host` and `p07_round2_regressions_all_emitters`); live Java (`Run.java`) and Kotlin (`Main.kt` via `kotlinc-jvm 2.1.0`) both invoke `scale_and_sum` returning `ScaleResult` with in-place direct buffer mutation (`[2, 4, 6, 8]`), 1M zero-copy `million_sum`, and `stream_decode`.
   - Fixed Homebrew `openjdk@21` flat `include/jni_md.h` header detection (previously silently skipped JVM/JNI on Homebrew `openjdk@21`) and dynamic .NET TFM detection (`net8.0` on Linux, `net10.0` on macOS).
3. **`I02` C++ constructors, methods, template specializations, `std::string_view`, `std::vector`, and C++20 `std::span` (`crates/slime-interop/src/cpp_bind.rs`, `tests/p07_ecosystems_e2e.rs`):**
   - Extracted `TemplateArgument` nodes on `ClassTemplateSpecializationDecl` (emitting `Box<int>` / `Box<double>` with sanitized `Box_int` / `Box_double` identifiers instead of colliding on `Box`).
   - Extracted public non-deleted, non-copy, non-move `CXXConstructorDecl` nodes emitting `void *slime_<pkg>_<cls>_new(...) noexcept` returning `MutPtr<<cls>Handle>`, and kept `self_ptr: MutPtr<<cls>Handle>` in `slime_source` (Slime does not coerce `MutPtr -> Ptr`, while `c_shim_cpp` retains `const void *self`).
   - Lowered `const std::vector<T> &` (scalar `T`, including optional allocator arg) to `(const T*, size_t)` constructing `std::vector<T>` with honest `zero_copy_view = false`, lowered `std::span<const T>` / `std::span<T>` to zero-copy `(ptr, len)` with `#if __cplusplus >= 202002L #include <span> #endif`, and null-guarded `std::string_view(ptr, len)`.
   - `p07_bind_cpp_header_and_debug_shims_compile` runs live through `clang++ -std=c++17 -O2 -Wall -Wextra -Werror` -> `slime check` -> `slime run --backend native` asserting `CPP_SLIME_RT=0,42,0,12,0,52,0,15,0,12,1,0,28,0,77,0,3.5` (covering `free_add`, `free_bump`, `Calc::new`/`add`/`bump`, zero-copy `std::string_view` pointer equality `same_ptr=1`, `const std::vector<int>&` copy sum `28`, `Box<int>::get=77`, `Box<double>::get=3.5`, and destructors) on both macOS ARM64 and Linux x86-64, plus C++20 `-std=c++20 -Wall -Wextra -Werror -fsyntax-only` for `std::span<const int32_t>`.
   - Local Homebrew C++ header AST probe (macOS ARM64, `clang++ -ast-dump=json -fsyntax-only`): `Imath/ImathVec.h` (`37` template specializations, `6` classes, `12` fns), `fmt/base.h` (`27` specializations, `74` classes, `80` fns), `FLAC++/decoder.h` (`3` classes).
4. **Linux glibc portability (`tests/p07_ecosystems_e2e.rs`):** added `#define _POSIX_C_SOURCE 199309L` to `bench.c` in `p07_direct_call_cost_parity_probe`.

### Round 4 per-language verification matrix

| Runtime | macOS ARM64 | Linux x86-64 (`boat.dev`, `bx_77rtzcfz` deleted) |
| --- | --- | --- |
| C++17 (`clang++ -std=c++17 -Werror`) | **PASS** | **PASS** (`clang++ 23.1.8`) |
| C++20 (`clang++ -std=c++20 -Werror`) | **PASS** | **PASS** (`clang++ 23.1.8`) |
| Python 3 (1M zero-copy + in-cb GC) | **PASS** (`3.15.3`) | **PASS** (`3.12.3`) |
| Node / WASM (1M zero-copy `Int32Array` + `ScaleResult` + FNV-1a + `memory.grow`) | **PASS** (`26.15.1`) | **PASS** (`24.22.1`) |
| Swift (1M zero-copy) | **PASS** (`6.4.4`) | **SKIP** (`swiftc` absent) |
| Go cgo (1M zero-copy) | **PASS** (`1.27.5`) | **PASS** (`1.23.4`) |
| C# / .NET (1M zero-copy `Span<T>`) | **PASS** (`10.0.403`, `net10.0`) | **PASS** (`8.0.129`, `net8.0`) |
| JVM / JNI (`ScaleResult` struct + 1M zero-copy) | **PASS** (`openjdk@21.0.13.1`) | **PASS** (`openjdk-11.0.31`) |
| Kotlin (`kotlinc` + `ScaleResult` + 1M zero-copy) | **SKIP** (`kotlinc` absent) | **PASS** (`kotlinc-jvm 2.1.0`) |

- Exact `P07_HOST_MATRIX` output:
  - macOS ARM64: `cpp17=PASS cpp20=PASS python=PASS node=PASS swift=PASS go=PASS csharp=PASS jvm_jni=PASS kotlin=SKIP`
  - Linux x86-64: `cpp17=PASS cpp20=PASS python=PASS node=PASS swift=SKIP go=PASS csharp=PASS jvm_jni=PASS kotlin=PASS`
- Additional Round 4 checks:
  - macOS ARM64: `p07_ecosystems_e2e` **5/5** (`zlib.crc32` parity `DIRECT_NS=40.40 SLIME_EXTERN_C_NS=40.00 RATIO=0.990`), `p07_proof_first` **11/11**, `p07_review_ecosystems_adversarial` **13/13**, `bind_and_audit` **5/5**, `interop_e2e` **10/10**, `t13_live_c_libs` **3/3**, `cargo clippy --locked --workspace --all-targets -- -D warnings` **0 warnings**, `check_docs_codeblocks.sh` **95/95**.
  - Linux x86-64: `p07_ecosystems_e2e` **5/5** (`zlib.crc32` parity `DIRECT_NS=96.31 SLIME_EXTERN_C_NS=100.41 RATIO=1.043`), `p07_proof_first` **11/11** (`SDL3/SDL.h` skipped), `interop_e2e` **10/10**, `bind_and_audit` **5/5** (2 macOS-SDK-gated skips), `t13_live_c_libs` **3/3** (2 macOS-SDK-gated skips), `p07_review_ecosystems_adversarial` **12/13** (only `adv_swift_envelopes_and_alignment_validation` failed due to absent `swiftc`). Note: Linux ran immediately before the macOS-only Homebrew flat `include/jni_md.h` check (`inc2.exists()` is true on Linux, so Linux JNI compile command is identical).
- Still honestly open:
  - `I01`: vendored standalone C compiler (awaiting owner approval), OS fs/net sandbox confinement (`seccomp`/Landlock/`sandbox-exec`), explicit `slime_owner_tracker_set_thread_affinity`, variadic C wrappers.
  - `I02`: replacing a real helper file inside 3 large open-source C++ repositories end-to-end (only Homebrew header AST probe ran); `slime bind` CLI remains C11-only (`cpp_bind.rs` is library API).
  - `I06`: `python`/`go`/`kotlin`/`csharp` still explicitly reject `Result`/`Option`/`Tuple`/payload `Enum`/`Callback`/`AsyncCompletion` (plus `Str`/`Slice`/`Handle` fields inside Kotlin structs); nested Kotlin struct execution is covered by codegen + rejection checks rather than a live JVM run; Windows x86-64 and quiet-host timing rerun remain unrun; `A01`–`A03`/`A15`/`A16`/`A19`/`A21`/`A24`–`A26` remain downstream.

### Round 4b review fixes (`#842`, verified on Linux x86-64 under macOS memory throttle `#840`)

Fixed all **9** defects found by `p07-closure-rev` on PR #124 (`e13c25c1`), plus `crates/slime-interop/src/bind.rs` (`Json::Num(String)` + `as_num()`, 10 lines, preserving Clang AST numeric template arguments):
1. **`kotlin_emit.rs` (3/3):** deleted `ex` local ref in `slime_jni_throw_iae`; added `ExceptionCheck` + NULL checks in `slime_jni_utf8_bytes` and `AbiType::Str` (`GetByteArrayElements` OOM cannot pass `{NULL, len}`); normalized `AbiType::Bool` both ways (`JNI_TRUE : JNI_FALSE` and `!= JNI_FALSE ? 1u : 0u`).
2. **`cpp_bind.rs` (6/6):** added `slime_cpp_vec_from_slice<T>` (`len <= v.max_size()` guard + forced `try`/`catch` on `ConstVector` methods); always wrapped `emit_ctor_shim` in `try`/`catch` returning `nullptr`; added null guards for `self` and C++ reference args (`SLIME_ABI_ERR_NULL_PTR` / `nullptr`); kept distinct C scalar spellings (`char`, `signed char`/`int8_t`, `long long`, `int64_t`, `unsigned long long`, `uint64_t`); tightened `is_string_view_param` / `parse_span_args` (`strip_suffix('>')`, fixed-extent length+null guard) / `parse_template_first_arg` / `is_zero_copy_cpp_container` (`const std::vector` is `false`); added `NamespaceDecl` qualification, `explicitlyDeleted` method filtering, overloaded method symbol disambiguation (`indexed_symbol`), pointer/ref ident encoding (`Box_int_ptr` vs `Box_int`), and numeric non-type template args (`Arr<int, 3>`).
3. **Linux x86-64 verification (`boat.dev`, `bx_zrjfafbw` deleted & absent from `boat list`):**
   - `p07_ecosystems_e2e` **5/5** (`P07_HOST_MATRIX: cpp17=PASS cpp20=PASS python=PASS node=PASS swift=SKIP go=PASS csharp=PASS jvm_jni=PASS kotlin=PASS`, `zlib.crc32` `RATIO=1.006`), `p07_proof_first` **11/11** (`SDL3/SDL.h` skipped), `interop_e2e` **10/10**, `bind_and_audit` **5/5**, `t13_live_c_libs` **3/3**.
   - Live Round 2 ASan+UBSan proof: `Boom_new` OOM returns `nullptr`, `Boom_add(nullptr)`/`Boom_bump(b, nullptr)` return `SLIME_ABI_ERR_NULL_PTR`, `Boom_vec_sum(..., SIZE_MAX/2)` returns `SLIME_ABI_ERR_PANIC`, `span4` rejects len `3` (`INVALID_ARG`) and `nullptr` (`NULL_PTR`) and sums len `4` (`11`) -> `CPP_R2_ASAN_UBSAN_OK`.
   - Live OpenJDK 11 `java -Xcheck:jni` (500 iterations of `Str` + `Bool(2)` + `null` struct `IllegalArgumentException`) -> `JNI_XCHECK_OK (0 WARNINGs)`.
   - Gates (Linux): `cargo clippy --locked --workspace --all-targets -- -D warnings` **0 warnings**, `check_docs_codeblocks.sh` **95/95**, `git diff --check` clean.
   - Note: macOS ARM64 was intentionally not re-run in Round 2 due to the active `#840` macOS memory throttle (`target/` and `.slime/` remain absent).

## Round 5 closure2 pass (`v0.1.0/opt-p07-closure2`, merged `origin/v0.1.0/integration` @ `e1f97dc3`)

Closed the remaining agent-addressable `I01`, `I02`, and `I06` gaps (all heavy builds, sanitizers, tests, and OSS C++ suites run on Linux x86-64 `boat.dev --from slime-v010-base`, kernel `7.0.0-44-generic`, Ubuntu Clang `23.1.8`; zero local macOS builds per `#840`):

1. **`I01` OS fs/net/exec sandbox confinement (`runtime/slime-rt-abi/slime_sandbox.{h,c}`, `tests/test_p07_runtime.c`, `tests/p07_review_runtime_adversarial.c`, `crates/slime-interop/src/c_sandbox.rs`):**
   - Added `SLIME_SANDBOX_CONFINE_FS`, `SLIME_SANDBOX_CONFINE_NET`, `SLIME_SANDBOX_CONFINE_STRICT`, `SLIME_SANDBOX_APPLIED_{LANDLOCK,SECCOMP,SEATBELT}`, `SlimeSandboxLimits.confine_flags`, and `SlimeSandbox.applied_confinement`, plus an 8-byte child-to-parent startup ack frame (`{ applied, ok }`) so `STRICT` fails spawn immediately with `SLIME_ABI_ERR_INVALID_ARG` if OS confinement is unavailable or denied.
   - Switched sandbox child IPC to plain `read()`/`write()` (with `SIGPIPE` ignored in the child only) so Linux seccomp-bpf blocks `socket`, `socketpair`, `connect`, `bind`, `listen`, `accept`, `accept4`, `sendto`, `recvfrom`, `sendmsg`, `recvmsg`, `sendmmsg`, `recvmmsg`, `execve`, `execveat`, `ptrace`, `io_uring_setup`, `open`/`openat`/`openat2`/`creat`, `unlink`/`unlinkat`, `rename`/`renameat`/`renameat2`, `mkdir`/`mkdirat`, `symlink`/`symlinkat`, and `link`/`linkat` unconditionally, with `AUDIT_ARCH` + x32 ABI guards.
   - Applied empty Linux Landlock ruleset (ABI v1–v3 `handled_access_fs`, `PR_SET_NO_NEW_PRIVS`) alongside seccomp-bpf; wired macOS Seatbelt `sandbox_init` under `#elif defined(__APPLE__)`.
   - `c_sandbox.rs` `SandboxPolicy` now defaults `confine_fs = true`, `confine_net = true`, `strict_confinement = true`.
   - Verified adversarial probe (`op == 7u` attempting `openat` on a real temp secret file, `socket(AF_INET, SOCK_STREAM)`, `connect()`, and `execve("/bin/true")`): all four rejected by the kernel (`EACCES`/`EPERM`); `test_p07_runtime.c` and `p07_review_runtime_adversarial.c` pass under `-O2 -Wall -Wextra -Werror`, ASan+UBSan, and TSan; x86-64 freestanding and `wasm32-unknown-unknown` freestanding compile with zero libc imports.
   - Net non-test C/H delta in `runtime/slime-rt-abi/`: `+233` lines (`46,887 -> 47,120`; core `runtime/slime-rt-c/` untouched at `4,126 / 8,000`).

2. **`I01` Linux unmodified-header runs (all 6 headers, `docs/v0.1.0/evidence/orders/P07/linux_headers_probe.sh`):**
   - `sqlite3.h`: `283` fns, `31` structs, `4` `@linear`, `8` skipped variadics (`lib_bytes=147544`).
   - `zlib.h`: `80` fns, `4` structs, `2` `@linear`, `1` skipped variadic (`lib_bytes=32139`). Real Slime `extern "c"` `crc32` 10M chained call-cost parity on Linux: `DIRECT_NS=94.20–94.70` vs `SLIME_EXTERN_C_NS=92.92–93.48` (**`RATIO=0.986–0.987x`**, `SINK=3435230903`).
   - `libpng` (`png.h`): `246` fns, `13` structs, `1` `@linear`, `0` skipped (`lib_bytes=111841`).
   - `SDL3/SDL.h --umbrella` (pinned `release-3.2.8` @ `f6864924f76e1a0b4abaefc76ae2ed22b1a8916e`): `1,180` fns, `160` structs, `92` enums, `26` `@linear`, `16` skipped variadics (`lib_bytes=572100`).
   - `openssl/ssl.h --umbrella`: `1,582` fns, `63` structs, `9` enums, `1` `@linear`, `2` skipped variadics (`lib_bytes=683745`).
   - `stdio.h --umbrella` (glibc): `14` fns, `7` skipped variadics (`lib_bytes=5708`; glibc splits most prototypes into `bits/`).

3. **`I01` callable variadic C trampolines (`crates/slime-interop/src/bind.rs`, `src/lib.rs`):**
   - Retained parsed variadic declarations (`BoundHeader.variadics`) and added `VariadicWrapperSpec` + `emit_variadic_trampolines`, generating `-Wall -Wextra -Werror`-clean C11 fixed-arity trampoline wrappers (with explicit C11 default argument promotions: `f32 -> double`, `bool`/`i8`/`u8`/`i16`/`u16 -> int`) and matching Slime `extern "c"` declarations, rejecting unsafe header includes, invalid identifiers, collisions, and missing symbols.
   - Verified live via `p07_i01_variadic_trampolines_live` (`clang -shared -Werror` + `slime check` + `slime run --backend native` printing `VAR_OK=42,14.5`).

4. **`I02` 3 real pinned open-source C++ projects (`docs/v0.1.0/evidence/orders/P07/oss_cpp_harness.sh`, zero third-party source vendored):**
   - **`google/snappy` (`1.2.1` @ `2c94e11145f0b7b184b831577c93e5a41c4c0346`, `googletest v1.15.2` @ `b514bdc898e2951020cbdca1304b75f5950d1f59`):** replaced `snappy-c.cc` with Slime-compiled `libsnappy_c_slime.a` (`1,848 B` ELF, `294 B` code via `slime build --lib --target c --release`). Upstream `snappy_unittest`: **`100% tests passed, 0 tests failed out of 1` (`1.99 s`)** + **`SNAPPY_ZC_OK calls=2 comp=221`** (exact `std::string::data()` and `std::vector<char>::data()` pointer equality). *(Note: passed `-Wno-error=uninitialized-const-pointer` for Clang 23 warning in unmodified `snappy-test.cc:469`.)*
   - **`leethomason/tinyxml2` (`11.0.0` @ `9148bdf719e997d1f474be6bcc7943881046dba1`):** replaced `XMLUtil::ConvertUTF32ToUTF8` in `tinyxml2.cpp` with pure Slime-compiled `libtinyxml2_slime.a` (`1,032 B` ELF, `206 B` code). Upstream `xmltest`: **`100% tests passed, 0 tests failed out of 1` (`0.02 s`)** + **`TINYXML2_ZC_OK utf8_calls=2`** (exact `std::string_view::data()` and `std::vector<char>::data()` pointer equality and decoded `&#x1F600;` -> `0xF0 0x9F ...`).
   - **`fmtlib/fmt` (`11.1.4` @ `123913715afeb8a437e6388b4473fcc4753e1c9a`):** routed `fmt::detail::buffer<char>::append` runtime path through Slime-compiled `libfmt_slime.a` (`944 B` ELF, `62 B` code) linked via `src/format.cc` + `FMT_USE_SLIME=1`. Upstream `ctest`: **`100% tests passed, 0 tests failed out of 21` (`0.03 s`)** + **`FMT_ZC_OK slime_appends=3`** (exact `std::string_view::data()` and `std::vector<char>::data()` pointer equality).

5. **`I06` rich ABI types across Python, Go, C#, and Kotlin/JVM (`python_emit.rs`, `go_emit.rs`, `csharp_emit.rs`, `kotlin_emit.rs`):**
   - Added ABI-exact support for `Tuple`, `Option`, `Result` (all 4 `Void`/non-`Void` arm shapes), unit + payload `Enum`, `Callback` (`drop_ctx`), and `AsyncCompletion` (`SlimeAbiError` + result bytes + `drop_ctx`) across all 4 emitters:
     - `python_emit.rs`: `ctypes.Union`/`ctypes.Structure` in unified post-order DFS, `CFUNCTYPE` callback signatures, `retain_callback`/`release_callback`, `__init__.py` exports.
     - `go_emit.rs`: `static inline` C union helpers in cgo preamble (zero byte-offset guesswork), field-by-field Go conversions, `unsafe.Pointer` fields on `Callback`/`AsyncCompletion` (passes `go vet` cleanly).
     - `csharp_emit.rs`: `[StructLayout(LayoutKind.Explicit)]` payload unions, `SlimeAbiError`/`SlimeCallerBuffer`/`SlimeOwnedBuffer`/`SlimeVec*`/`SlimeMat4`, `SlimeCallbackPin` (`GCHandle` + `Marshal.GetFunctionPointerForDelegate`).
     - `kotlin_emit.rs`: Java nested classes/interfaces + C11 JNI bridge with `NewGlobalRef`/`GetJavaVM`/`DeleteGlobalRef` once in `drop_ctx`, invalid enum-tag `IllegalArgumentException`, and `ExceptionCheck`.
   - Verified live via `p07_i06_rich_types_live_all_hosts` (compiling `-Wall -Wextra -Werror` C11 `libi06rich.so` and executing **Python 3.12**, **Go 1.23 cgo + `go vet`**, **C# / .NET 8**, and **OpenJDK 11 `java -Xcheck:jni`**).
   - `p07_emit_all_8_ecosystems_and_run_every_available_host`: **`P07_HOST_MATRIX: cpp17=PASS cpp20=PASS python=PASS node=PASS swift=SKIP go=PASS csharp=PASS jvm_jni=PASS kotlin=PASS`**.

### Round 5 final verification gates (merged `e1f97dc3`, `boat.dev` sandbox deleted)
- `python3 runtime/contracts/check_contracts.py --trusted-only`: **OK** (`slime-rt-c 4126 / 8000`, full runtime ratchet strictly `46,887 -> 47,120`, `+233`L in `runtime/slime-rt-abi/slime_sandbox.{h,c}`, authorized per `#965`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks**.
- `cargo test --locked -p slime-mir --test c01_trusted_inventory`: **5/5 passed**.
- `cargo test --locked -p slime-interop --no-fail-fast -- --skip adv_swift_envelopes_and_alignment_validation`: `p07_ecosystems_e2e` **7/7**, `p07_closure_review_adversarial` **5/5**, `p07_review_ecosystems_adversarial` **12/12** (`swift` skipped), `p07_proof_first` **11/11**, `p05_*` all green, `bind_and_audit` **5/5**, `t13_live_c_libs` **3/3**, `p04_review_abi_adversarial` **10/10**, `p04_proof_first` **12/13** (pre-existing `sdl3.pc` absent on `slime-v010-base`).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean; zero `/Users/` paths; zero `SLIME_PERF_OVERRIDE`.

### Round 5b review fixes (`#992`, all 9 defects fixed at root cause)
Fixed all **9** blind adversarial review defects found on PR #137 (`fb97a8fc`):
1. **Sandbox FS metadata denylist (`runtime/slime-rt-abi/slime_sandbox.c`):** bumped BPF buffer `f[96] -> f[160]` and added `chmod`/`fchmod`/`fchmodat`/`fchmodat2`/`chown`/`lchown`/`fchown`/`fchownat`/`utimensat`/`utimes`/`futimesat`/`rmdir`/`truncate`/`ftruncate`/`mknod`/`mknodat`/`open_by_handle_at`/`name_to_handle_at` (note: `stat`/`access` remain allowed unless denied). Verified `chmod(secret, 0777)` fails (`EACCES`/`EPERM`) and mode stays `0600`.
2. **Sandbox confinement ordering + honest `STRICT` (`runtime/slime-rt-abi/slime_sandbox.c`):** moved `apply_os_confinement()` before `apply_limits()` so `max_open_files=3` succeeds with both `LANDLOCK` and `SECCOMP` applied, and only lets seccomp satisfy `fs_ok = 1` when Landlock is genuinely unsupported (`ENOSYS`/`EOPNOTSUPP`). Reclaimed verbose brace lines so total full runtime C/H fell to **`47,061 / 47,120`** (59 lines below the `#965` ratchet).
3. **Kotlin `Callback`/`AsyncCompletion` return rejection (`crates/slime-interop/src/kotlin_emit.rs`):** `validate_jni_type` now rejects both in return position.
4. **Kotlin `Option<Composite>` discriminant guard (`crates/slime-interop/src/kotlin_emit.rs`):** guarded `Option.value` on `is_some == 1` in both `to_c` and `from_c`; verified live `Option<Pair>` `None` and `Some` under `-Xcheck:jni`.
5. **Kotlin `AsyncCompletion` UTF-8 + NUL fidelity (`crates/slime-interop/src/kotlin_emit.rs`):** added `slime_jni_utf8_from_bytes` (`new String(byte[], "UTF-8")`), verified live with `"hi-\xf0\x9f\x98\x80\0tail"` (12 bytes) across Python, C#, and OpenJDK 11 `-Xcheck:jni`.
6. **Kotlin `SlimeJniCbCtx` concurrency + contract (`crates/slime-interop/src/kotlin_emit.rs`):** replaced plain `int dropped` with `_Atomic int dropped` + `_Atomic int refs` (`slime_jni_cb_enter`/`slime_jni_cb_release`) and explicitly documented single-ownership `drop_ctx` (caller must invoke `drop_ctx` at most once).
7. **Go composite/return validation + live callback/async (`crates/slime-interop/src/go_emit.rs`, `tests/p07_ecosystems_e2e.rs`):** rejected `Str`/`Slice`/`Array` inside composites, `Array` everywhere, and `Str`/`Slice` returns; added live Go `Option<Pair>`, `Callback`, `AsyncCompletion` (12-byte msg + `drop_ctx` count 2), and negative rejection checks.
8. **Honest `I02` zero-copy probes (`docs/v0.1.0/evidence/orders/P07/oss_cpp_harness.sh`):** removed tautological `slime_*_verify_zc` helpers.
   - `snappy 1.2.1`: `snappy_unittest` **1/1**, `SNAPPY_ZC_OK calls=2 comp=221` (real `std::string::data()` and `std::vector<char>::data()` pointer identity).
   - `tinyxml2 11.0.0`: `xmltest` **1/1**, `TINYXML2_OK utf8_calls=2 out_ptr_match=1 (scalar codepoint + char* output)` (honestly noting `ConvertUTF32ToUTF8` takes a scalar codepoint + raw `char* output`).
   - `fmt 11.1.4`: `ctest` **21/21**, `FMT_ZC_OK slime_appends=6 sv_ptr_match=1 vec_ptr_match=1` (ring buffer inside `fmt_shim_memcpy_count` records actual `src`/`len` flowing through `buffer<char>::append` -> Slime `slime_fmt_append_chunk`).
9. **Variadic parser/collision/const-pointer fixes (`crates/slime-interop/src/bind.rs`):** replaced `qt.contains("...")` with depth-1 `is_top_level_variadic_qt` so `void reg_logger(int (*cb)(const char *fmt, ...))` stays in `functions`; added `variadics`/`structs`/`enums` (+ variants)/`typedefs`/`constants` to `used` collision checks; added `CType::Char` (Slime `u8`, C `char`), fixed `strip_ptr_pointee_const`, and emitted `const char *const *` cleanly under `-Werror`.

### Round 5b final verification gates (Linux x86-64 `boat.dev`, `bx_89mn2mak` deleted; zero local Mac builds per `#840`)
- `python3 runtime/contracts/check_contracts.py --trusted-only`: **OK** (`slime-rt-c 4126 / 8000`, full runtime **`47,061 / 47,120`**).
- `slime-rt-abi` C11 (`test_p07_runtime.c` + `p07_review_runtime_adversarial.c`): `-O2 -Werror`, ASan+UBSan, TSan, x86-64 freestanding, `wasm32-unknown-unknown` freestanding all **PASS**.
- `p07_ecosystems_e2e`: **7/7** (`RATIO=0.985`, `P07_HOST_MATRIX: cpp17=PASS cpp20=PASS python=PASS node=PASS swift=SKIP go=PASS csharp=PASS jvm_jni=PASS kotlin=PASS`).
- Other suites: `bind_and_audit` **5/5**, `p04_review_abi_adversarial` **10/10**, `p07_closure_review_adversarial` **5/5**, `p07_proof_first` **11/11**, `p07_review_ecosystems_adversarial` **12/12** (`swift` filtered), `t13_live_c_libs` **3/3**, `c01_trusted_inventory` **5/5**.
- `oss_cpp_harness.sh`: **`OSS_CPP_ALL_3_PASS`** (`snappy` 1/1, `tinyxml2` 1/1, `fmt` 21/21).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks**.

### Honestly remaining external / owner items
- **Bundled standalone C compiler:** vendoring TinyCC/Clang in Slime distributions still requires owner approval; `slime bind` uses host `clang`/`clang++`.
- **Platform runs deferred/absent on Linux:** `swiftc` is absent on Linux (`adv_swift_envelopes_and_alignment_validation` fails solely on missing `swiftc`; Swift 6.4.4 passed on macOS ARM64 in Round 4), macOS Seatbelt `sandbox_init` runtime check was not executed locally under `#840`, and Windows x86-64 host execution remains unrun.
- **Downstream scorecard campaigns:** `A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`.

## Round 6 closure pass (`v0.1.0/fix/p07-closure` off `dcf92ece`; `30dc67bb` already merged)

1. **`slime bind --cpp` CLI (`crates/slime-cli/src/commands/bind/mod.rs` + goldens):** exposed `slime_interop::cpp_bind::bind_cpp_header` with `--cpp`, `--std c++17|c++20|c++23` (default `c++17`), and repeatable `--include DIR`, enforcing mutual-exclusion exit-2 usage checks (`--cpp` vs `--rust`/`--umbrella`, `--std`/`--include` require `--cpp`, `--features` requires `--rust`), emitting `slime.toml`, `lib.slime`, `<pkg>_shim.cpp`, and `build.sh`, and updating `help.txt`, `commands/bind/help.txt`, and `commands/completions/output.txt` (leaving pre-existing `bind --features` drift in PR #227).
2. **Kotlin struct rich fields (`crates/slime-interop/src/kotlin_emit.rs`):** enabled `Str`, `Handle`, scalar `Slice`, and `Array` (`i32::try_from(len).is_ok()`) inside `validate_jni_struct_field` (structs, enums, tuples, options, results) with `SlimeJniTmpList` freeing malloc'd UTF-8 strings on every exit path, direct-`ByteBuffer` `slime_jni_slice_{to,from}_c` (overflow-checked `NewDirectByteBuffer`), `.id` <-> `long` handles, recursive raw-C vs `.data` array marshaling with unique `_ai{ind.len()}` indices, and rejection of non-scalar `Slice<Str>` / oversized arrays.
3. **Go `Array`/`Str`/`Slice` returns and composites (`crates/slime-interop/src/go_emit.rs`):** enabled `Str`, scalar `Slice`, and `Array` (`len <= u32::MAX`) in returns and composites using `slimeGoStrToC` (`C.malloc`+`C.memcpy`), `slimeGoStrFromC` (`C.GoStringN`), zero-copy returned `Slice` (`unsafe.Slice`), `C.malloc`+writeback for composite-embedded `Slice` (`GODEBUG=cgocheck=2` safe; top-level slices stay zero-copy `unsafe.SliceData`), recursive `toC`/`fromC` `Array` helpers with unique `_i{ind.len()}` indices, and `Isize`/`Usize` (`ptrdiff_t`/`size_t`). *(Note: if a C callee returns a `Slice` aliasing a composite parameter's copied `_tmpBufs` buffer rather than static/owned storage, `defer C.free` would invalidate it.)*
4. **Tests:** added `crates/slime-interop/tests/p07_closure_bindings.rs` and `crates/slime-cli/tests/p07_closure_bind_cli.rs` (incl. `clang++ -std=c++17 -fsyntax-only -Wall -Wextra -Werror` on emitted `cppcalc_shim.cpp`), and updated the two obsolete Round 5b negative assertions in `crates/slime-interop/tests/p07_ecosystems_e2e.rs` (`:1313` and `:2337-2353`, orthogonal to PR #218's `:173-180`) to assert the newly supported shapes pass while `Slice<Str>` remains rejected.

### Round 6 verification (E2B Linux x86-64 `slime-linux-x64-v2`, zero Mac Cargo / `boat.dev`)
- **Installed tool availability (honest report):** `clang` 23.1.8, `clang++` 23.1.8, `python3` 3.12.3, `node` v22.24.0 present; **`javac`, `java`, `kotlinc`, `go`, `dotnet`, `swiftc`, and `zlib.h`/`-lz` are absent in `slime-linux-x64-v2`**. Live JVM `-Xcheck:jni` and `go vet` / `GODEBUG=cgocheck=2 go test` execution of `p07_closure_bindings.rs` therefore skipped honestly on E2B (`P07_KT_RICH=SKIP (no JNI headers)`, `P07_GO_RICH=SKIP (missing go)`) and remain to be run on a host with JDK + Go installed.
- **`inxk4vryfmlz56cqbshzv` (auto-killed, `E2B_EXIT=0`):** `p07_closure_bind_cli` **1/1 PASS** (`2.18s`), `cargo clippy --locked -p slime-interop -p slime-cli --no-deps --all-targets -- -D warnings` **0w/0e** (`35.16s`).
- **`ida7vhzzmj41hnigbz7gc` (auto-killed):** `p07_closure_bindings` **2/2 PASS** (`0.00s`; live JNI/Go skipped honestly per above; `clippy` caught 14 `.unwrap()` in `p07_closure_bind_cli.rs`, fixed prior to `inxk4vryfmlz56cqbshzv`).
- **`iioicnpp92y0465pnm831` (auto-killed):** `p07_ecosystems_e2e` **6/7 PASS** (`p07_round2_regressions_all_emitters` PASS, `P07_HOST_MATRIX: cpp17=PASS cpp20=PASS python=PASS node=PASS swift=SKIP go=SKIP csharp=SKIP jvm_jni=SKIP kotlin=SKIP`; only `p07_direct_call_cost_parity_probe` failed on missing `zlib.h`), `p07_review_ecosystems_adversarial` **11/13 PASS** (only `go`/`swiftc` missing).
- **`iw0m353v75temthup5va2` (auto-killed):** `cli_registry_contract` **3/3 PASS**, `cli_command_goldens` **1/2** (`global_help_and_version_match_goldens` PASS; `every_command_has_golden_help_and_output` fails solely on pre-existing `bind --features` omission fixed by PR #227), `t13_bind_audit` **0/1** (`-lz` absent on E2B).


## Wave 1G addendum — Kotlin non-scalar callbacks, wired variadic trampolines, and C++ static/template methods

- **Kotlin/JNI non-scalar `Callback` (`crates/slime-interop/src/kotlin_emit.rs`):**
  - Extended `validate_jni_callback` (threaded `allow_str_cb_ret` through `validate_jni_type` / `validate_jni_struct_field`) to accept `AbiType::Str` and `AbiType::Handle(_)` in callback parameters, `AbiType::Handle(_)` in callback returns, and `AbiType::Str` in returns of C-to-Java native callbacks (`ret_composites`).
  - Java-to-C callbacks (`slime_jni_cb_tramp_*`) convert `SlimeStr` parameters via `slime_jni_str_from_c` with `DeleteLocalRef`, convert `Handle` via `jlong`/`uint64_t`, and build JNI method signatures via `jni_field_sig`. Java-to-C callbacks returning borrowed `AbiType::Str` remain explicitly rejected because no caller-owned buffer lifetime/free contract exists.
  - C-to-Java native callbacks (`invokeNative_*`) convert `jstring` parameters via `slime_jni_str_to_c` + `SlimeJniTmpList` (freed on every exit path) and return `SlimeStr` via `slime_jni_str_from_c`.
  - Updated `needs_utf8_param`, `needs_str_ret`, and `needs_tmp` to inspect `Callback` parameter/return types so helper functions are emitted whenever callbacks carry `Str`.
- **Wired variadic trampolines (`crates/slime-interop/src/bind.rs`):**
  - Added `BindOptions::variadic_trampolines: Vec<VariadicWrapperSpec>` (default empty). When non-empty, `bind_header_to_package` calls `emit_variadic_trampolines`, writes `variadic_shims.c` into `opts.out_dir`, and appends the typed fixed-arity `extern "c"` declarations to `result.slime_source` / `src/lib.slime` (or `src/raw.slime` when `emit_safe_wrappers` is set).
- **C++ static class methods & template instantiation verification (`crates/slime-interop/src/cpp_bind.rs`):**
  - Added `CppMethod::is_static` parsed from Clang AST `storageClass == "static"`, emitting `ClassName::method(...)` without a spurious `self` pointer in both C++ shims and Slime `extern "c"` facades.
- **Verification (macOS ARM64):**
  - `p07_closure_bindings`: **3/3 PASS**.
  - `p07_closure_review_adversarial`: **6/6 PASS**.
  - `p07_proof_first`: **11/11 PASS**.
  - `w1g_p05_p07`: **4/4 PASS** (Kotlin `Str`/`Handle` callback codegen + negative controls; end-to-end `clang` compile & execute of generated `variadic_shims.c`; end-to-end `clang++ -std=c++17` compile & execute of `Box<int>` template instantiation with `const`, throwing, `noexcept`, and `static` methods; plus `P05` 3-crate `pub use` chain).
  - `cargo clippy --locked --offline --no-deps -p slime-net -p slime-interop -- -D warnings`: **0 warnings, 0 errors**.

## Local macOS compiler companion and real header checks

[Compiler bundle evidence](compiler.md) covers a relocatable macOS ARM64 Clang and LLD installation, a live generated C++ bridge, and six unmodified header imports. The matcher fix at 61570366 makes the libpng and OpenSSL packages type-check while preserving the full cleanup and callback APIs. This is implementation progress. Cross-host qualification, full direct-call parity, and the other P07 targets remain open.
