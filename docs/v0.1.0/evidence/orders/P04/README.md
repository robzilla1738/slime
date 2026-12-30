# P04 — Specify a durable foreign boundary

**Agent:** `p04-builder`
**Base:** `v0.1.0/integration` at `4e25d22dfea2667fbbc910dd8b1945ac6773f8aa` (merged `d2ec94b2e32a830accfeba640428e6b1b4875ccc` and `d6a732feec3b6350dcb020aaf700aa536b2e006e`)
**Work branch:** `v0.1.0/work/P04-specify-a-durable-foreign-boundary`
**Proof-first failing commit:** `8f00ec55`
**Hosts / toolchains:**
- macOS ARM64 (`arm64-apple-darwin27.3.0`), `rustc 1.100.1` (`stable-aarch64-apple-darwin`), Homebrew `clang`/`clang++` `23.1.8`, Apple `clang` `21.0.0` (used for `gen_slime_binding.py` parity check), `Python 3.15.3`.
- Linux x86-64 (`boat.dev`, `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`), Ubuntu `clang`/`clang++` `23.1.8` (`--from slime-v010-base`).

## Summary of root-cause deliverables

1. **Standalone versioned C11/C++17 ABI v1 runtime (`runtime/slime-rt-abi/{slime_abi_v1.h,slime_abi_v1.c}`):**
   - Kept strictly separate from `runtime/slime-rt-c/` (which `C01` actively holds) so existing freestanding and guarded binaries gain zero bytes.
   - Versioned handshake (`SLIME_ABI_VERSION_MAJOR=1`, `MINOR=0`, `PATCH=0`, `SLIME_ABI_VERSION_PACK`, `SlimeAbiHeader`, `slime_abi_header_check`) rejecting smaller `struct_size`, major mismatch, older minor, pointer-width mismatch, and digest mismatch.
   - Slices and UTF-8 strings (`SlimeStr`, `SlimeBytes`, `SlimeMutBytes`, `slime_slice_validate`, `slime_str_validate`): empty `{ NULL, 0 }` and aligned dangling pointers accepted; embedded NUL permitted; strict RFC 3629 UTF-8 validation; rejects `NULL` with `len > 0`, non-power-of-two alignment, misaligned pointers (including empty misaligned), `len * elem_size` overflow, and lengths exceeding `PTRDIFF_MAX`.
   - Standardized non-unwinding errors (`SlimeAbiStatus` `0..=18`, `SlimeAbiError`), thread-local panic containment (`slime_abi_catch` / `slime_abi_raise` using `_Thread_local` `setjmp`/`longjmp` stack in hosted mode; traps in `-DSLIME_FREESTANDING`).
   - Caller-owned buffers (`SlimeCallerBuffer`, `slime_caller_buf_init`, `slime_caller_buf_write`) writing all-or-nothing and reporting `required_len` on `SLIME_ABI_ERR_BUFFER_TOO_SMALL`.
   - Allocator provenance (`SlimeAllocProvenance`, `SlimeOwnedBuffer`, `slime_owned_buf_alloc`, `slime_owned_buf_free`) enforcing exact-owner single free (`SLIME_ABI_ERR_ALLOC_MISMATCH`, `SLIME_ABI_ERR_DOUBLE_FREE`), ZST sentinel handling with zero backing heap calls, and cleanup on misaligned allocator returns.
   - Generational type-tagged opaque handles (`SlimeOpaqueHandle`, `SlimeHandleTable`, retiring slots at `UINT32_MAX` to prevent ABA reuse, running destructors exactly once, draining live handles on table destroy).
   - Callbacks (`SlimeCallback`, `slime_callback_drop` once-only teardown) and atomic exactly-once async completion + cancellation (`SlimeCancelToken`, `SlimeAsyncCompletion`, `PENDING -> COMPLETING -> DONE`, using `uint32_t` layout identical in C11 and C++17).
   - During Linux TSan verification, caught and fixed a real data race on `comp->cancel` between `slime_completion_fire` and `slime_completion_cancel` by switching all accesses to `__atomic_load_n` / `__atomic_store_n`.

2. **ABI model, compatibility checker, C11/C++17 emitters (`crates/slime-interop/src/{abi,c_emit,lib,cost_report,rust_emit,swift_emit,ts_emit}.rs`, `crates/slime-lower/src/app_descriptor.rs`):**
   - Added `SLIME_ABI_VERSION*` / `pack_abi_version`, `AbiType::{Callback, AsyncCompletion, CallerBuffer, OwnedBuffer, AbiError}`, `AbiError::{LayoutOverflow, InvalidAlignment}`, `ExportModule::abi_digest`, `abi_digest_with_handles`, `AbiIncompatibility`, and `check_abi_compatibility`.
   - Replaced `saturating_mul` and unchecked struct/enum/option/result layout arithmetic with overflow-checked `checked_of` / `checked_align_up` validated across both `TargetAbi::WASM32` and `TargetAbi::NATIVE64`.
   - Rejected non-power-of-two native handle alignment in `emit_slime_c_header`, reserved header guards containing `__` in `validate_c_names`, colliding mangled helper types (`Tuple([A, B_C])` vs `Tuple([A_B, C])`), and fixed `slime_out` collision naming (`slime_out_1`, ...).
   - Added `emit_cpp_header` emitting C++17 companion headers (`.hpp`) with zero-copy `std::string_view` / `SliceView<T>` adapters, move-only RAII handle wrappers, digest `static_assert`, and `SLIME_CPP_BOUNDARY_BEGIN`/`END` exception containment.

3. **C header importer & binding generator fixes (`crates/slime-interop/src/bind.rs`, `runtime/contracts/gen_slime_binding.py`, `runtime/slime-rt-bindings/src/lib.slime`):**
   - Fixed anonymous `typedef struct { ... } Name;` / `union` resolution (including `slime_http_config_v1_t`).
   - Fixed target-aware `long`/`unsigned long` widths (ILP32/LLP64 32-bit vs LP64 64-bit).
   - Fixed `header_matches` so `#include "sub/api.h"` no longer leaks into `api.h` via basename matching.
   - Added union member comments, variadic fixed-parameter diagnostics, proposed ownership notes on every `extern "c"` function, 16-pass macro evaluation with `*`/`/`/`%`/ternary/comparisons/logical ops/`0b...`/integer casts, function-pointer return extraction, and strict JSON trailing-token/escape/surrogate rejection.
   - Fixed `gen_slime_binding.py` (L11 tracked note) to unwrap `ElaboratedType`/`AttributedType`/`ParenType`, emit opaque forward-declared typedef structs (making Apple clang 21 and Homebrew clang 23 produce byte-identical output for all 629 functions), and inspect `*` before stripping leading `const ` (fixing `const T *` emitted as `MutPtr<T>`). Regenerated `runtime/slime-rt-bindings/src/lib.slime`.

4. **Specification (`docs/spec/05-interop-and-budgets.md` §6):**
   - Documented the complete ABI v1 contract, privacy defaults, ownership/aliasing/threading/panic-containment rules, and remaining P07 scope.

## Proof-first failing tests & controls (`8f00ec55` on `4e25d22d`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test p04_proof_first -- --nocapture
```

Observed pre-fix result: **`2 passed; 11 failed`**:
- Controls passed: `control_valid_c11_header_round_trips_struct_and_str`, `control_bind_simple_named_struct_and_macro`.
- Defects reproduced (11/11 failed): `defect_array_layout_silently_saturates_on_overflow`, `defect_mangled_tuple_collision_silently_drops_type`, `defect_emit_slime_c_header_accepts_non_power_of_two_handle_align`, `defect_emit_c_header_accepts_reserved_double_underscore_guard`, `defect_emit_c_header_missing_version_and_abi_digest`, `defect_bind_drops_anonymous_typedef_struct`, `defect_bind_hardcodes_long_as_64bit_on_32bit_target`, `defect_bind_header_matches_basename_leaks_subdir_header`, `defect_bind_json_parser_accepts_trailing_garbage`, `defect_bind_macro_chain_depth_and_arith`, `probe_real_installed_headers_status` (`gen_slime_binding.py --check` stale under clang 23 and failing on `ElaboratedType` under clang 21).

## Post-fix verification commands & results

### macOS ARM64 (`rustc 1.100.1`, Homebrew `clang 23.1.8`, Apple `clang 21.0.0`)

```sh
python3 runtime/contracts/gen_slime_binding.py --write
python3 runtime/contracts/gen_slime_binding.py --check
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p04_mac/c_o2 && /tmp/p04_mac/c_o2
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p04_mac/c_asan && /tmp/p04_mac/c_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=thread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p04_mac/c_tsan && /tmp/p04_mac/c_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -c runtime/slime-rt-abi/slime_abi_v1.c -o /tmp/p04_mac/abi.o
clang++ -std=c++17 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-sanitize-recover=all runtime/slime-rt-abi/tests/test_p04_abi_v1.cpp /tmp/p04_mac/abi.o -o /tmp/p04_mac/cpp_asan && /tmp/p04_mac/cpp_asan
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_abi_v1.c -o /tmp/p04_mac/fs.o && test -z "$(nm -u /tmp/p04_mac/fs.o)"
clang --target=wasm32-unknown-unknown -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_abi_v1.c -o /tmp/p04_mac/w32.o
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test p04_proof_first --test p04_foreign_boundary --test interop_e2e --test bind_and_audit --test t13_live_c_libs --test cost_report_tests --test l11_cost_visibility --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test t13_bind_audit --test t13b_cli_links_e2e --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `gen_slime_binding.py --check`: `Slime binding fresh: 629 functions` on **both** Apple clang 21 and Homebrew clang 23 (byte-identical).
- C11 ABI v1 (`-O2`, ASan+UBSan, TSan after `comp->cancel` atomic fix): `PASS: P04 ABI v1 C11 suite` (0 warnings, 0 races).
- C++17 ABI v1 (ASan+UBSan): `PASS: P04 ABI v1 C++17 suite`.
- Freestanding `nm -u`: empty (`MAC_FS_NM=EMPTY`); `wasm32-unknown-unknown` compile: `MAC_WASM32=OK`.
- `slime-interop`: `bind_and_audit` **5/5**, `cost_report_tests` **7/7**, `interop_e2e` **10/10**, `l11_cost_visibility` **4/4**, `p04_foreign_boundary` **3/3** (incl. C11 + C++17 execution, `wasm32` `static_assert`s, incompatibility checks, `sqlite3.h`/`zlib.h`/`png.h`/`openssl/ssl.h` + `lib.slime` clean parse), `p04_proof_first` **13/13**, `t13_live_c_libs` **3/3**.
- `slime-cli`: `t13_bind_audit` **1/1**, `t13b_cli_links_e2e` **5/5**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors** (run on `5eab4a59` with P04 changes; subsequent merge `d6a732fe` touched only `slime-stdlib`, `slime-cli/tests/l10_*`, `std/`, `packages/stream_parser/slime.lock`, and `docs/`).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`) on `25ecdaea`.
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean on `25ecdaea`.

### Linux x86-64 (`boat.dev`, Clang 23.1.8, kernel `7.0.0-44-generic`, all P04 sandboxes deleted)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p04/c_o2 && /tmp/p04/c_o2
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p04/c_asan && /tmp/p04/c_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=thread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p04/c_tsan && /tmp/p04/c_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -c runtime/slime-rt-abi/slime_abi_v1.c -o /tmp/p04/abi.o
clang++ -std=c++17 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-sanitize-recover=all runtime/slime-rt-abi/tests/test_p04_abi_v1.cpp /tmp/p04/abi.o -o /tmp/p04/cpp_asan && /tmp/p04/cpp_asan
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_abi_v1.c -o /tmp/p04/fs.o && test -z "$(nm -u /tmp/p04/fs.o)"
clang --target=wasm32-unknown-unknown -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -c runtime/slime-rt-abi/slime_abi_v1.c -o /tmp/p04/w32.o
```

Observed results:
- Initial Linux TSan run caught a real race on `comp->cancel` in `slime_completion_fire`/`slime_completion_cancel` (fixed via `__atomic_load_n`/`__atomic_store_n`); initial Linux glibc build also caught missing `_POSIX_C_SOURCE 200809L` in `test_p04_abi_v1.c`.
- Re-run after fixes: C11 `-O2`, ASan+UBSan, TSan (0 warnings), C++17 ASan+UBSan, `LINUX_FS_NM=EMPTY`, `LINUX_WASM32=OK`. (`clang -m32` skipped due to absent 32-bit x86 multilib glibc headers in `slime-v010-base`.) All P04 sandboxes deleted (`bx_4zhy58qj`, `bx_zwu5qr9j`, `bx_zypua6jy`, `bx_6wrejykp`).

## Paired release size and performance (P04 on `5eab4a59` vs `d2ec94b2`, equal 45-char checkout paths)

```sh
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/p04_base_perf.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/p04_base_perf.json --out /tmp/p04_head_perf.json --max-growth-pct 2
```

| Metric | Base (`d2ec94b2`) | Head (P04 on `5eab4a59`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `31,597,344` B | `31,673,648` B | **`+0.241%`** (≤ +1.00%) |
| `hello.binary_bytes` | `33,528` B | `33,528` B | **`+0.000%`** |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` B | `172,312` B | **`+0.000%`** |
| `order_service.binary_bytes` | `290,072` B | `290,072` B | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033` B | `29,033` B | **`+0.000%`** |
| `shop.cache_bytes` | `45,052` B | `45,056` B | **`+0.009%`** |
| `order_service.cache_bytes` | `158,364` B | `158,364` B | **`+0.000%`** |
| `hello.check_ms` | `5.08` ms | `5.29` ms | `+4.1%` |
| `dispatch.check_ms` | `14.60` ms | `12.85` ms | **`-12.0%`** |
| `shop.check_ms` | `16.53` ms | `24.38` ms | `+47.5%` |
| `order_service.check_ms` | `28.55` ms | `34.05` ms | `+19.3%` |
| `hello.release_build_ms` | `296.54` ms | `262.76` ms | **`-11.4%`** |
| `dispatch.release_build_ms` | `1,863.76` ms | `2,060.78` ms | `+10.6%` |
| `shop.release_build_ms` | `1,012.52` ms | `1,262.06` ms | `+24.6%` |
| `order_service.release_build_ms` | `1,880.23` ms | `2,610.91` ms | `+38.9%` |

All 8 `shop` `object_bytes` entries are byte-for-byte identical. No `SLIME_PERF_OVERRIDE` was used. No compile/codegen hot paths (`slime-syntax`, `slime-hir`, `slime-check`, `slime-llvm`, `slime-lower/src/mir_lower.rs`) were modified; timing variance reflects concurrent swarm CPU contention on the shared 18-core host and remains disclosed for quiet-machine rerun (`A17`).

## Round 2 fixes (addressing all 17 Round 1 blind review defects)

1. **`runtime/slime-rt-abi/{slime_abi_v1.h,slime_abi_v1.c}` (#1–#8):**
   - `slime_abi_header_check`: rejects unknown/unsupported `actual->flags` (`(actual->flags & ~expected->flags) != 0u`) and enforces `expected->struct_size >= sizeof(SlimeAbiHeader)` and `actual->struct_size >= expected->struct_size`.
   - `slime_owned_buf_free`: rejects `expected_vtable == NULL` (no bypass) and documents `owner_id` disambiguation when allocators share a vtable.
   - `slime_handle_table_destroy`: drains every remaining active handle (catching panics inside destructors in hosted mode) and frees `table->entries` before re-raising the first error.
   - `slime_completion_fire`: validates `(result_ptr, result_len)` before mutating state; in hosted mode invokes `on_complete` and `drop_ctx` inside `slime_abi_catch` so `drop_ctx` runs once and `comp->state` always reaches `SLIME_COMPLETION_DONE` before propagating any error. Added `SlimeCancelToken` lifetime contract note.
   - `slime_abi_raise` / `slime_abi_catch`: copies bounded error text (`256`-byte buffer in `SlimeCatchFrame` + TLS `g_slime_last_err_msg`) so `out_err->message` remains valid after stack unwind / clobber.
   - Added `#ifndef SLIME_*_DEFINED` guards on `SlimeAbiStatus`, `SlimeAbiError`, `SlimeCallerBuffer`, `SlimeAllocProvenance`/`SlimeOwnedBuffer`, and `SlimeCancelToken` so generated `.h` and `slime_abi_v1.h` compile cleanly in either include order.

2. **`crates/slime-interop/src/{abi,c_emit,rust_emit,lib}.rs` (#9–#16):**
   - Aligned `AsyncCompletion` callback typedef in `c_emit.rs` with `SlimeCompletionFn` (`const SlimeAbiError *err, const uint8_t *result_ptr, size_t result_len`), and emitted `SlimeStr`/`SlimeAbiError` whenever `AsyncCompletion` is used.
   - Added `emit_slime_cpp_header` (using `abi_digest_with_handles` and `&handle_` destructor calls), guarded `if (err_code_out)` in `SLIME_CPP_BOUNDARY_END`, and rejected C++ reserved keywords (e.g. `class`) as namespaces.
   - Enforced 32-bit address-space bounds (`<= u32::MAX`) on `TargetAbi::WASM32` layouts in `abi.rs`.
   - Rejected duplicate `destroy_symbol` across handles and colliding `module.functions` entries whose signature does not match `fn(Handle(id)) -> Void`.
   - Shared `validate_native_handles` across `emit_slime_c_header`, `emit_slime_cpp_header`, and `emit_rust_cartridge`, rejecting `size % align != 0` and non-power-of-two alignments.
   - Defined and publicly re-exported `#[repr(C)]` ABI v1 envelope structs (`SlimeStr`, `SlimeAbiError`, `SlimeCallerBuffer`, `SlimeAllocProvenance`, `SlimeOwnedBuffer`, `SlimeCancelToken`, `Callback`, `AsyncCompletion`) with layout assertions in `emit_rust_cartridge` (and recursed into `Callback`/`AsyncCompletion` in `collect_slice_types`).
   - Added generated ABI version/digest/ptr-width macros, include guards, and `{name}_Fn` typedefs to `validate_c_names`.

3. **`runtime/contracts/gen_slime_binding.py` & `runtime/slime-rt-bindings/src/lib.slime` (#17):**
   - Fixed multi-level pointer `const` parsing so only qualifiers after the previous `*` govern the outermost pointer level. Regenerated `lib.slime` (fixing 18 signatures including `const char **` -> `MutPtr<Ptr<u8>>` and `char * const *` -> `Ptr<MutPtr<u8>>`; verified byte-identical `629 functions` on both Apple clang 21 and Homebrew clang 23).

### Round 2 verification results

- **macOS ARM64 (`rustc 1.100.1`, Homebrew `clang 23.1.8`, Apple `clang 21.0.0`):**
  - `gen_slime_binding.py --check`: `Slime binding fresh: 629 functions` on both Apple clang 21 and Homebrew clang 23.
  - `runtime/slime-rt-abi`: C11 `-O2`, ASan+UBSan, TSan (0 warnings), C++17 ASan+UBSan, freestanding `nm -u` empty, `wasm32-unknown-unknown` OK (incl. all Round 1 regressions #1–#7 in `test_p04_abi_v1.c`).
  - `slime-interop`: `bind_and_audit` **5/5**, `cost_report_tests` **7/7**, `interop_e2e` **10/10**, `l11_cost_visibility` **4/4**, `p04_foreign_boundary` **4/4** (incl. regressions #8–#17 and `rustc --edition=2021 --crate-type=lib -D warnings` on generated Rust cartridge with ABI v1 types), `p04_proof_first` **13/13**.
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `bash tools/check_docs_codeblocks.sh`: **95/95 OK**; `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean.
- **Linux x86-64 (`boat.dev`, Clang 23.1.8, sandbox `bx_3wcnm5ce` deleted):** C11 `-O2`, ASan+UBSan, TSan (0 warnings), C++17 ASan+UBSan, `LINUX_FS_NM=EMPTY`, `LINUX_WASM32=OK`.
- **Size/perf note:** Round 2 touches no compile/codegen hot paths; Round 1 paired `ci_perf_guard.py` baseline (`d2ec94b2` vs P04 on `5eab4a59`) remains above.

## Disclosed open items (honest gaps)

- **Scope reserved for P07 / later orders:** bundling a standalone C compiler, process/sandbox isolation for risky C libraries, importing C++ classes/templates/exceptions directly, replacing files in 3 large open C++ projects, and full 6-library unmodified-header call-cost parity benchmarks remain owned by P07.
- **`runtime/slime-rt-c/` untouched:** `C01` actively holds `runtime/slime-rt-c/` and `runtime/contracts/check_contracts.py`; therefore ABI v1 lives in `runtime/slime-rt-abi/` without modifying `slime_rt.c` or adding `slime_rt.h` panic-hook coupling yet.
- **Unrun checks:** quiet-host `ci_perf_guard.py` timing rerun, Windows MSVC / Linux `i386 -m32` multilib runs, umbrella header sibling-include mode for `SDL3/SDL.h` (strictly filtered by default so `sub/api.h` never leaks), and full scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`).
