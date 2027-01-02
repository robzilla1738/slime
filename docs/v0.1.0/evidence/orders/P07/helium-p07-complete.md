# P07 Evidence · Safe Struct/Enum Facades, Keyword Sanitization, Portable C11 Headers & Multi-Host Parity (`helium-p07-complete`)

- **Branch:** `v0.1.0/fix/helium-p07-complete` (base `origin/v0.1.0/fix/jan-progress` @ `8e17be57`)
- **Author:** `helium-p07-interop`
- **Scope:** `crates/slime-interop/src/bind.rs`, `crates/slime-interop/tests/p07_complete_abi_and_hosts.rs`, `tools/toolchain/{portable/inttypes.h,driver.rs,compiler.rs,stage.py,tests/test_portable_headers.py}`, and this document (`crates/slime-interop/src/c_sandbox.rs` and root checkout untouched; zero `unsafe` added; zero nerfs).
- **Environment (macOS ARM64):** `Darwin arm64`, `rustc 1.100.1`, Homebrew `clang`/`clang++` `23.1.8`, `LLD 23.1.8`, `Python 3.15.3`, `Go 1.27.5`, `.NET 10.0.403`, `Node v26.15.1`.
- **Environment (E2B Linux x86-64, auto-killed):** `slime-linux-x64-v2`, `Linux 6.1.190+ x86_64`, Landlock ABI `2`, `rustc 1.101.0`, Ubuntu `clang`/`clang++` `23.1.8`, `Python 3.12.3`, `Node v22.24.0` (`go`/`dotnet`/`javac` absent).

## Root Causes Closed (TDD Order)

1. **SDK-free portable freestanding C11 `<inttypes.h>` in relocatable Clang companion (`8396f158` -> `916c60ec`):**
   - Clang 23's own `lib/clang/23/include/` provides `<stdint.h>`, `<stddef.h>`, `<stdbool.h>`, `<stdarg.h>`, `<limits.h>`, `<float.h>`, and `<stdalign.h>` under `-nostdinc -ffreestanding`, but `<inttypes.h>` failed with `fatal error: 'inttypes.h' file not found` because it unconditionally invokes `#include_next <inttypes.h>`.
   - Added MIT/Apache-2.0 `tools/toolchain/portable/inttypes.h` defining C11 §7.8.1 `PRI*`/`SCN*` macros and `imaxdiv_t` strictly from compiler-predefined `__INT*_FMT*__` / `__UINT*_FMT*__` macros (target-accurate across LP64 macOS/Linux, ILP32, and LLP64 Windows; zero Apple SDK, glibc, or hosted libc declarations).
   - Staged into `libexec/slime/llvm/include/slime-portable/inttypes.h` on both macOS and Linux in `stage.py`, checked in `compiler.rs::bundled_root()`, and exposed via `slime-cc --portable-include-dir` in `driver.rs`.
   - Verified `slime_abi_v1.c`, `slime_ownership_debug.c` (`-DSLIME_FREESTANDING`), and a multi-header probe compile cleanly under `env -i PATH="" LD_LIBRARY_PATH=""` with `-nostdinc -isystem <portable> -isystem <clang_res> -ffreestanding -Wall -Wextra -Werror`. Negative control omitting `--portable-include-dir` still fails on `<inttypes.h>`.
2. **`bind.rs` safe-wrapper struct/enum completeness & keyword parameter sanitization (`3e3284f5` -> `bind.rs` fix):**
   - `emit_slime_source` interpolated raw `p.name` in `extern "c"` and `capability` blocks without `sanitize_ident`, and `is_slime_keyword` omitted `needs`, `defer`, `errdefer`, `export`, `linear`, `as`, `async`, `await`, `move`, and `ref` (emitting invalid `fn_kw(defer: i32, errdefer: i32, needs: i32)`).
   - `emit_safe_wrapper_source` omitted `pub use raw.{...}` re-exports for plain `@copy` structs, unions, enums, enum variant constants, and typedefs, and dropped every function taking or returning a plain `@copy` C struct or returning an enum. Fixed by computing `safe_structs` via fixed-point recursion (excluding opaque handles, bitfields, raw-pointer fields, and `Unsupported` fields), re-exporting safe types/enums/variants/typedefs via deduplicated `pub use raw.{...}`, and wrapping plain `@copy` struct-by-value and enum parameters/returns directly without `Ptr`/`MutPtr` leaks.
   - Live `slime check` caught that `slime-check` rejects `Ptr<Struct>`/`MutPtr<Struct>` automatic single-call lending (`E0301`), so `emit_safe_wrapper_source` keeps pointer-lending wrappers strictly for byte slices and scalars while leaving `vec_dot_ptr`/`vec_scale_mut` intact in `raw.slime`.
3. **Live multi-header C/C++ & multi-struct 1M-element host parity (`crates/slime-interop/tests/p07_complete_abi_and_hosts.rs`):**
   - Multi-header C11 (`types.h` + `ops.h` + umbrella `api.h` with `<stdint.h>`, `<inttypes.h>`, `<stdbool.h>`, `<stddef.h>`): live `slime check` + `slime build --release` consuming `mhdr` safe wrappers (`Vec2d` by value, `OpMode` enum, `OP_ADD`/`OP_MUL`, `c_defer`/`c_errdefer`/`c_needs`), strict `-Werror` `NumBox` union `memcpy` accessors (`i` and `f`), and 5,000,000-iteration direct C vs Slime `extern "c"` `add_mix` call-cost parity (`DIRECT_NS=0.920`, `SLIME_NS=0.856`, **`RATIO=0.930`** on shared host, exact sink match).
   - Multi-header C++20 (`sub/base_types.hpp` + `engine.hpp` with namespace, class, static/const/overloaded methods, `Accumulator<int32_t>` template instantiation, `std::string_view` & `std::span` zero-copy pointer-identity returns, `const std::vector<int32_t>&`, `const std::string&`, throwing exception containment) compiled with `clang++ -std=c++20 -Werror` and executed live via Python `ctypes` on both macOS and E2B Linux.
   - Multi-struct `SensorReading { Vec2f, SensorMode, u64 }` + `Option<(i32, f64)>` + `1,000,000`-element `i32` zero-copy pointer-identity sum verified live in Python 3 (`ctypes`/`memoryview`) on macOS & Linux, Go (`go vet` + `GOEXPERIMENT=cgocheck2 go test`) on macOS, and C# (`.NET 10` `Span<int>`/`fixed`) on macOS.

## Commands

```sh
# macOS ARM64
cargo build --locked --offline --release -p slime-cli --bin slime
SLIME_BIN="$CARGO_TARGET_DIR/release/slime" cargo test --locked --offline -p slime-interop \
  --test p07_complete_abi_and_hosts --test p07_helium_closures --test p07_review_helium_adversarial \
  --test p07_linux_sandbox_wire --test p07_closure_bindings --test p07_closure_review_adversarial \
  --test p07_ecosystems_e2e --test p07_kotlin_callback_returns --test p07_proof_first \
  --test p07_review_ecosystems_adversarial --test p07_review_maple_adversarial \
  --test w1g_p05_p07 --test w1g_review_aspen_interop_adversarial --test bind_and_audit \
  --test interop_e2e --no-fail-fast
cargo clippy --locked --offline --no-deps -p slime-interop --all-targets -- -D warnings
rustc --edition=2021 -D warnings tools/toolchain/driver.rs -o /tmp/slime_cc_check
python3 -B tools/toolchain/tests/test_portable_headers.py -v
SLIME_BIN="$CARGO_TARGET_DIR/release/slime" python3 -B tools/toolchain/tests/test_compiler.py -v

# E2B Linux x86-64 (slime-linux-x64-v2, auto-killed)
python3 -B tools/toolchain/tests/test_portable_headers.py -v
python3 -B tools/toolchain/tests/test_linux_toolchain.py -v
python3 -B tools/toolchain/tests/test_review_helium_linux_tc.py -v
cargo test --offline -p slime-interop \
  --test p07_complete_abi_and_hosts --test p07_helium_closures --test p07_review_helium_adversarial \
  --test p07_linux_sandbox_wire --test p07_closure_bindings --test p07_closure_review_adversarial \
  --no-fail-fast -- --nocapture
cargo clippy --offline --no-deps -p slime-interop --all-targets -- -D warnings
```

## Results Before and After

- **TDD red (`8396f158`):** `test_portable_headers.py` failed (`slime-cc --portable-include-dir` exited `1`).
- **TDD red (`3e3284f5`):** `p07_complete_abi_and_hosts` failed on `p07_multi_header_c_safe_wrappers_and_direct_abi` (unsanitized `defer`/`errdefer`/`needs`, missing `pub use raw.{...}`, dropped `@copy` struct & enum wrappers); `p07_multi_header_cpp20_host_parity` and `p07_go_csharp_python_multi_struct_and_1m_zero_copy` passed as controls.
- **After — macOS ARM64 (`task-640`, `task-636`):**
  - `slime-interop` (**15** binaries): **`86/86` passed, `0` failed, `0` ignored** (`p07_complete_abi_and_hosts` `3/3`, `p07_ecosystems_e2e` `8/8`, `p07_helium_closures` `6/6`, `p07_review_helium_adversarial` `6/6`, `p07_linux_sandbox_wire` `1/1`, `p07_closure_bindings` `3/3`, `p07_closure_review_adversarial` `6/6`, `p07_kotlin_callback_returns` `3/3`, `p07_proof_first` `11/11`, `p07_review_ecosystems_adversarial` `13/13`, `p07_review_maple_adversarial` `4/4`, `w1g_p05_p07` `4/4`, `w1g_review_aspen_interop_adversarial` `3/3`, `bind_and_audit` `5/5`, `interop_e2e` `10/10`).
  - `P07_MHDR_PARITY` (`task-636`, 5M `add_mix` calls): `DIRECT_NS=0.920 SLIME_NS=0.856 RATIO=0.930`.
  - `clippy --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `rustc --edition=2021 -D warnings tools/toolchain/driver.rs`: **exit 0**.
  - `test_portable_headers.py`: **1/1 OK** (`20.238s`).
  - `test_compiler.py`: **5/5 OK** (`10.584s`).
- **After — E2B Linux x86-64 (`task-641`, `task-649`, auto-killed `i5kugw60dko7z7ljyi7bt`, `iy84trp25mn6ikqp47t5n`):**
  - `test_portable_headers.py`: **1/1 OK** (`7.860s`).
  - `test_linux_toolchain.py`: **3/3 OK** (`1.561s`).
  - `test_review_helium_linux_tc.py`: **3/3 OK** (`2.313s`, `Staged 349 files`).
  - `slime-interop` (**6** binaries): **`25/25` passed, `0` failed** (`p07_complete_abi_and_hosts` `3/3`, `p07_helium_closures` `6/6`, `p07_review_helium_adversarial` `6/6`, `p07_linux_sandbox_wire` `1/1`, `p07_closure_bindings` `3/3`, `p07_closure_review_adversarial` `6/6`; `go`/`dotnet`/`javac`/`release/slime` absent on E2B, honestly skipped).
  - `clippy --all-targets -- -D warnings`: **0 warnings, 0 errors** (`9.08s`).

## Honest Open Gaps

- **Pre-existing `slime-hir` root-package `mod raw` flattening (`E0210`):** running `slime check <bound_pkg>` directly on a `emit_safe_wrappers = true` package reports `E0210: duplicate top-level definition` because `slime-hir` flattens `src/raw.slime` and `src/lib.slime` into the root namespace, whereas consuming `<bound_pkg>` as a dependency (`allow_trusted = true`) checks and builds cleanly with `0` errors. Out of scope here (`crates/slime-hir/` untouched).
- **Pre-existing `slime-check` `Ptr<Struct>` / `MutPtr<Struct>` lending:** automatic single-call lending supports scalars and byte slices only, so struct-pointer functions stay in `raw.slime`.
- **Full hosted SDK-free libc:** `include/slime-portable/inttypes.h` covers freestanding C11 format macros and `imaxdiv_t` only; hosted POSIX/Apple SDK/glibc headers (`stdio.h`, `stdlib.h`, `pthread.h`, etc.) and OS linker libraries remain host inputs.
- **External/platform items:** Windows x86-64 host execution, quiet-machine `RATIO` qualification, `tools/dist/package_toolchain.sh` archive bundling of Linux companion, and full `slime-cli` workspace tests remain open.

## Round 2 Review Fix (`#203` / `#204`)

- Fast-forwarded `origin/v0.1.0/review/helium-p07-complete` (`3bb591c4`, `crates/slime-interop/tests/p07_review_helium_complete.rs`) verbatim with zero edits to the review test.
- Added `|| td.target.to_slime() == name` to the typedef skip guard in `crates/slime-interop/src/bind.rs` (`emit_safe_wrapper_source`), matching `emit_slime_source` (`if target != name`) so self-alias typedefs (e.g. `typedef int i32;`, `typedef uint64_t u64;`, `typedef _Bool bool;`) never emit dangling `pub use raw.{i32}` re-exports.
- **Verification (macOS ARM64, clean `helium-p07-complete-r2` target dir deleted after push):**
  - `cargo test --locked --offline -p slime-interop --test p07_review_helium_complete --test p07_complete_abi_and_hosts --no-fail-fast -- --nocapture`: `p07_review_helium_complete` **3/3 ok** (`0.15s`), `p07_complete_abi_and_hosts` **3/3 ok** (`5.09s`; live `release/slime` was already verified in Round 1 and not rebuilt for this 1-line typedef skip).
  - `cargo clippy --locked --offline --no-deps -p slime-interop --all-targets -- -D warnings`: **0 warnings, 0 errors** (`6.13s`).

