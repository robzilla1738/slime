# P07 — `slime-interop` Closure Pass (`helium-p07-interop`)

**Agent:** `helium-p07-interop`
**Base:** `origin/v0.1.0/fix/jan-progress` at `63495054` (`634950548f00b1a75051a50ae13572c17ab45ad7`)
**Branch:** `v0.1.0/fix/helium-p07-interop`
**Commits:**
- Failing TDD proof commit: `b6a3a2c7` (`test(p07): add failing TDD proofs for interop Go/C#/variadic/C++/sandbox defects`)
- Implementation fix commit: `8fc38403` (`fix(p07): harden Go Option/Enum/Str, C# fixed arrays, variadics, C++ views/overloads, and bindgen sandbox`)

**Scope:** Strictly inside `crates/slime-interop/` and `docs/v0.1.0/evidence/orders/P07/`. `tools/toolchain/`, `runtime/`, and the root checkout were untouched.

## Summary of defects found and fixed

1. **Go cgo emitter (`crates/slime-interop/src/go_emit.rs`):**
   - Guarded `fromC_<Option>` decoding on `if out.IsSome { out.Value = ... }` instead of unconditionally decoding uninitialized/garbage `c.value` (which could dereference bogus pointers or attach a `runtime.SetFinalizer` to a garbage handle ID when `is_some == 0`).
   - Added exhaustive unit-variant `case <tag>:` arms plus `default: panic("slime: invalid enum tag")` in both `toC_<Enum>` and `fromC_<Enum>` on payload enums (matching Kotlin's fail-closed `IllegalArgumentException`).
   - Fixed `go_needs_str_from_c` to inspect `f.params` in addition to `f.ret`, `structs`, and `enums`, eliminating undefined `slimeGoStrFromC` compile failures on modules with param-only `Option<Str>`/`Tuple<Str, ...>`/`Result<Str, ...>`.
   - Verified live on Go 1.27.5 with `go vet ./...` and `GOEXPERIMENT=cgocheck2 go test -v ./...` (poisoned `0xAB` `None` `Option<Handle>` yields `DestroyCount() == 0` after `runtime.GC()`, corrupt enum tag `99` panics).

2. **C# / .NET emitter (`crates/slime-interop/src/csharp_emit.rs`):**
   - Kept unrolled `E0..E{len-1}` fields for `AbiType::Array(inner, len)` when `len <= 4096`.
   - For `len > 4096`, emits `public unsafe fixed {ety} Data[{len}];` for C#-`fixed`-eligible primitives (`bool`/`i8`/`u8`/`i16`/`u16`/`i32`/`u32`/`i64`/`u64`/`f32`/`f64`, within `i32::MAX`) instead of unrolling unbounded fields (previously `183,760` bytes for `len = 8192`), and fails closed with `AbiError::InvalidSliceElement` for non-primitive oversized arrays (e.g. `Array<Str, 8192>`).

3. **Variadic C trampolines (`crates/slime-interop/src/bind.rs`):**
   - Rejected C11/Slime keywords (`return`, `static`, `fn`, `match`, etc.) and `bound.linear_handles` wrapper-name collisions in `emit_variadic_trampolines`.
   - Upgraded `format_variadic_wrapper_notes` to inspect each skipped variadic's fixed signature and return type via `ctype_to_c_decl`, distinguishing directly-wrappable declarations from unsupported fixed-signature ABI shapes (e.g. `__int128` / `void` parameter).

4. **C++ importer (`crates/slime-interop/src/cpp_bind.rs`):**
   - Validated `opts.std` strictly against `c++11|14|17|20|23` and `gnu++11|14|17|20|23` (rejecting injected flag strings like `"c++17 -DHIJACK=1"`).
   - Fixed `const std::string &` / `const std::basic_string<char> &`: added `CppParamLowering::ConstString` lowering to `(const char *ptr, size_t len)` via `slime_cpp_str_from_slice` (`#include <string>`, `max_size()` check, forced `try`/`catch`, null-to-empty matching existing `StringView`/`ConstVector` review contract), and fixed `is_zero_copy_cpp_container` to return `false` for `const std::string &`.
   - Disambiguated overloaded top-level free functions via `seen_funcs: BTreeSet<(String, String)>` + `indexed_symbol` instead of dropping all overloads after the first.
   - Added `CppRetLowering` emitting real zero-copy `(const char **out_ptr, size_t *out_len)` and `(<const> T **out_ptr, size_t *out_len)` output parameters (with null guards) for `std::string_view` and scalar `std::span<T>` return types, matching `slime_source` (`MutPtr<Ptr<u8>>` / `MutPtr<usize>`), and included `<span>` when only return types use `std::span`.
   - Verified live on both macOS Apple Clang 21.0.0 and E2B Linux Ubuntu Clang 23.1.8 (`-std=c++20 -O2 -Wall -Wextra -Werror`).

5. **Sandbox shim & bindgen OS confinement (`crates/slime-interop/src/c_sandbox.rs`, `bind.rs`, `cpp_bind.rs`):**
   - Rejected ASCII-case op macro collisions (`foo` vs `Foo`) in `emit_sandbox_shim`.
   - Added zero-`unsafe` `run_confined_command` and `BindOptions::sandbox_bindgen` / `CppBindOptions::sandbox_bindgen` (defaulting to `cfg!(target_os = "macos")`):
     - On macOS, wraps `clang` / `clang++` bindgen subprocesses in `/usr/bin/sandbox-exec` denying `network*` and `file-write*` outside `/dev/null` (preserving `current_dir` and env overrides). Verified live: `bind_header` succeeds on real headers (incl. `SDL3/SDL.h`, `openssl/ssl.h`, `stdio.h`, `sqlite3.h`, `zlib.h`, `libpng`) and the exact profile denies file writes, TCP `bind()`, and TCP `connect()` with `PermissionError`.
     - On non-macOS, explicitly requesting `sandbox_bindgen = true` fails closed with `BindError::ToolIo` (never silently running unconfined). Runtime C library Landlock + seccomp confinement remains in `runtime/slime-rt-abi/slime_sandbox.c` and was re-verified live on E2B Linux x86-64.

Note: `result` / `option` / `tuple` / payload `enum` / `callback` / `async_completion` support, 1M-element zero-copy Node/WASM buffers, `BindOptions::variadic_trampolines`, and `CppMethod::is_static` were already present on `63495054`; this pass closed the concrete remaining bugs/gaps found by direct code audit and live macOS/Linux execution without duplicating landed code.

## TDD before / after (`crates/slime-interop/tests/p07_helium_closures.rs`)

Before fix (`b6a3a2c7` on `63495054`):

```sh
cargo test --locked --offline -p slime-interop --test p07_helium_closures
```

Observed: **`1 passed; 5 failed`** (`control_go_result_guards_arms` passed; all 5 defect tests failed: missing `slimeGoStrFromC` + unguarded `Option` + silent bad enum tag, `183,760` B unrolled C# array, accepted `wrapper_name "return"`, `is_zero_copy_cpp_container("const std::string &") == true`, accepted `foo`/`Foo` op macro collision).

After fix (`8fc38403`):

- macOS ARM64 (`rustc 1.100.1`, Apple Clang `21.0.0`, Python `3.15.3`, Go `1.27.5`, Node `v26.15.1`, .NET `10.0.403`, OpenJDK `21`):

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-interop --test p07_helium_closures
cargo clippy --locked --offline -p slime-interop --all-targets -- -D warnings
cargo test --locked --offline -p slime-interop --no-fail-fast --test bind_and_audit --test p07_closure_bindings --test p07_closure_review_adversarial --test p07_ecosystems_e2e --test p07_kotlin_callback_returns --test p07_proof_first --test p07_review_ecosystems_adversarial --test p07_review_maple_adversarial --test w1g_p05_p07 --test w1g_review_aspen_interop_adversarial --test t13_live_c_libs --test interop_e2e --lib
```

Observed macOS results:
- `p07_helium_closures`: **6/6 PASS** (`16.64s`)
- `cargo clippy --locked --offline -p slime-interop --all-targets -- -D warnings`: **0 warnings, 0 errors**
- `bind_and_audit`: **5/5 PASS** (`0.27s`)
- `interop_e2e`: **10/10 PASS** (`8.31s`)
- `p07_closure_bindings`: **3/3 PASS** (`4.04s`, live macOS OpenJDK 21 + Go 1.27.5 — previously skipped on E2B)
- `p07_closure_review_adversarial`: **6/6 PASS** (`11.67s`, incl. 1M zero-copy Node/WASM)
- `p07_ecosystems_e2e`: **8/8 PASS** (`29.19s`, incl. C++17/20, Python, Node, Swift, Go, C#, OpenJDK 21)
- `p07_kotlin_callback_returns`: **3/3 PASS** (`1.20s`)
- `p07_proof_first`: **11/11 PASS** (`4.03s`, all real headers under `sandbox-exec`)
- `p07_review_ecosystems_adversarial`: **13/13 PASS** (`2.13s`)
- `p07_review_maple_adversarial`: **4/4 PASS** (`1.41s`, incl. live macOS Seatbelt + `-Xcheck:jni`)
- `w1g_p05_p07`: **4/4 PASS** (`36.49s`)
- `w1g_review_aspen_interop_adversarial`: **3/3 PASS** (`3.57s`)
- `t13_live_c_libs`: **2/3 PASS** (`t13_live_sqlite3_bind_linear_e0221_and_dlopen_lifecycle` failed solely because `target/release/slime` was not built in this isolated worktree)

- E2B Linux x86-64 (`slime-linux-x64-v2`, kernel `6.1.190+ x86_64`, `rustc 1.101.0`, Ubuntu Clang `23.1.8`, Python `3.12.3`, Node `v22.24.0`; `go`, `dotnet`, `javac`, `kotlinc` absent on image; sandboxes `ib3cnruncptr50tt05te7` and `ikc0vq82h5casduap7iu7` auto-killed):

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -lpthread -o /tmp/p07sb/t_o2 && /tmp/p07sb/t_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/test_p07_runtime.c -lpthread -o /tmp/p07sb/t_asan && /tmp/p07sb/t_asan
clang -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/p07_review_runtime_adversarial.c -lpthread -o /tmp/p07sb/adv_o2 && /tmp/p07sb/adv_o2
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/slime_ownership_debug.c runtime/slime-rt-abi/slime_sandbox.c runtime/slime-rt-abi/tests/p07_review_runtime_adversarial.c -lpthread -o /tmp/p07sb/adv_asan && /tmp/p07sb/adv_asan
clang -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c runtime/slime-rt-abi/slime_ownership_debug.c -o /tmp/p07sb/own_fs.o
clang -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c runtime/slime-rt-abi/slime_sandbox.c -o /tmp/p07sb/sb_fs.o
nm -u /tmp/p07sb/own_fs.o /tmp/p07sb/sb_fs.o
clang --target=wasm32-unknown-unknown -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c runtime/slime-rt-abi/slime_ownership_debug.c -o /tmp/p07sb/own_w.o
clang --target=wasm32-unknown-unknown -std=c11 -O2 -ffreestanding -fno-builtin -DSLIME_FREESTANDING -Wall -Wextra -Werror -c runtime/slime-rt-abi/slime_sandbox.c -o /tmp/p07sb/sb_w.o
llvm-nm -u /tmp/p07sb/own_w.o /tmp/p07sb/sb_w.o
cargo test --locked -p slime-interop --test p07_helium_closures
cargo clippy --locked -p slime-interop --no-deps --all-targets -- -D warnings
cargo test --locked -p slime-interop --test p07_closure_bindings --test p07_review_ecosystems_adversarial -- --skip adv_swift_envelopes_and_alignment_validation
```

Observed E2B Linux results:
- `test_p07_runtime.c` (`-O2 -Werror` and ASan+UBSan): **`PASS: P07 runtime ownership_debug + sandbox suite`** (Landlock + seccomp enforced live).
- `p07_review_runtime_adversarial.c` (`-O2 -Werror` and ASan+UBSan): **`PASS: P07 blind runtime adversarial suite`** (deliberate child SEGV at line 99 contained cleanly by parent).
- Freestanding x86-64 `nm -u`: only `slime_abi_error_make`, `slime_abi_error_ok`.
- Freestanding `wasm32-unknown-unknown` `llvm-nm -u`: only `__indirect_function_table`, `__stack_pointer`, `slime_abi_error_make`, `slime_abi_error_ok`.
- `p07_helium_closures`: **6/6 PASS** (`6.31s`, incl. fail-closed `sandbox_bindgen = true` on Linux and live Ubuntu Clang 23.1.8 C++20 `std::string`/`std::string_view`/`std::span`/overloads).
- `cargo clippy --locked -p slime-interop --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `p07_closure_bindings`: **3/3 PASS** (`0.43s`; live Go/JNI skipped honestly on E2B where absent, verified live on macOS above).
- `p07_review_ecosystems_adversarial`: **11/12 PASS** (`adv_go_handle_return_and_keyword_compile` failed solely because `go` is absent on `slime-linux-x64-v2`; `swift` filtered — both passed on macOS above).

## Disclosed remaining items

- **Zero-`unsafe` Linux bindgen subprocess sandbox:** `slime-interop` inherits `[workspace.lints.rust] unsafe_code = "forbid"`, so it cannot directly call `prctl`/`syscall` from Rust to apply Landlock/seccomp before `execve("clang")`. Explicit `sandbox_bindgen = true` therefore fails closed on non-macOS hosts; Linux Landlock + seccomp confinement is enforced and live-verified in `runtime/slime-rt-abi/slime_sandbox.c`. A standalone external launcher binary (in `tools/toolchain/` or `runtime/slime-rt-abi/`) would be needed to enable `sandbox_bindgen = true` directly on Linux.
- **Outside this crate's write scope / external:** Linux/Windows Clang companion bundles (`tools/toolchain/`), `kotlinc` execution on this macOS host (`kotlinc` absent; JVM/JNI ran live via OpenJDK 21), Windows x86-64 live host verification, clean non-dev OS host qualification, and quiet-host timing/size campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`).
- **Node/N-API vs WASM:** Node 26 runs the 1M-element zero-copy `Int32Array` kernel over `WebAssembly.Memory` (`adv_node_1m_zero_copy_and_memory_grow`, `p07_emit_all_8_ecosystems_and_run_every_available_host` both PASS). Native N-API addon packaging (separate from the WASM emitter) is not yet emitted by `ts_emit.rs`.
- **macOS Seatbelt note:** On macOS ARM64, `(deny network*)` blocks `bind()` and `connect()` with `EPERM`, though `socket()` descriptor creation itself succeeds.
- **`t13_live_sqlite3_bind_linear_e0221_and_dlopen_lifecycle`:** Requires `target/release/slime` built in the checkout (not built in this crate-scoped worktree).

## Round 2 review fix (`#53` / `#55`, fast-forwarded `4052b47c`)

- **`cpp_bind.rs`:** Replaced per-name `fn_counts`/`method_counts` with shared `alloc_unique_symbol(base, &mut used_syms)` across ctors, destructors, methods, and free functions in both `c_shim_cpp` and `slime_source`, eliminating `foo`/`foo_1` overload symbol collisions (`p07_review_helium_adversarial::cpp_bind_overload_name_collision_with_literal_suffix`).
- **Polish (`#53`):** Added remaining Slime keywords (`uses`, `needs`, `take`, `defer`, `errdefer`, `test`, `capability`, `export`, `linear`, `copy`) to `bind.rs::is_c_or_slime_keyword`, and split `csharp_emit.rs` `Array` `i32::MAX` overflow vs non-primitive element diagnostics.
- **Verification (macOS ARM64):** `p07_review_helium_adversarial` **6/6**, `p07_helium_closures` **6/6**, `p07_ecosystems_e2e` **8/8**, `w1g_p05_p07` **4/4**, `w1g_review_aspen_interop_adversarial` **3/3**, `cargo clippy --locked --offline -p slime-interop --all-targets -- -D warnings` **0 warnings, 0 errors**.
