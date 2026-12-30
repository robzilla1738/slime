# L13 — Support trusted systems primitives

**Agent:** `l13-builder`
**Base:** `v0.1.0/integration` at `35341d326ae575dc8152c2d23abcff94ca47084b` (merged latest `origin/v0.1.0/integration` `03bd65e1c133f176158508e2a5a7609de8100ef7` incl. `L09`, `D03`, `G01`, `S03`)
**Work branch:** `v0.1.0/work/L13-support-trusted-systems-primitives`
**Proof-first failing commit:** `d224b88852bb92bc4b3f35e382be66c38f144d73`
**Implementation commit:** `d45efa49` (merged with `03bd65e1` at `fec055679027f51fb84d2ce99bce5ddcabf186d8`)
**Host / toolchain (local):** macOS `27.3.1` (`arm64`, 18 CPUs), `rustc 1.100.1`, `cargo 1.100.1`, `Homebrew clang version 23.1.8`, `Python 3.15.3`
**Host / toolchain (Linux `boat.dev`):** `Linux 7.0.0-44-generic` (`x86_64`), `Ubuntu clang version 23.1.8` (sandbox deleted after run; `No sandboxes.`)

## Summary of root-cause changes

1. **Freestanding C11 explicit low-level primitives (`runtime/slime-rt-c/slime_primitives.h`, `runtime/slime-rt-c/slime_primitives.c`).**
   - Separate TU so `runtime/slime-rt-c/slime_rt.c` stays unchanged and guarded binaries grow by `+0 B`.
   - Zero libc imports under `-DSLIME_FREESTANDING -ffreestanding` (`nm -u` empty on both macOS ARM64 and Linux x86-64), zero process-global mutable state, C++17 clean.
   - Implements explicit non-zero allocator identity (`SlimeAllocId`), power-of-2 alignment and overflow-safe `align_up`, overflow-safe disjoint range checks/splits/copies (`SlimeByteRange`), zero-heap generational provenance table with permanent retirement on `UINT32_MAX`, root-linked sub-ranges, and pin protection (`SlimeProvTable`, `SlimeProvToken`), typed initialization state machine with rollback and single-drop enforcement (`SlimeInitSlot`), C11 atomic memory-order validation and freestanding atomics (`SlimeMemOrder`), DMA handoff state machine with pinning, `RELEASE`/`ACQUIRE` fences, exclusive CPU lockout while submitted, exact sequence matching, cancellation, and reclaim integrated with L11 `SlimePin` (`SlimeDmaDesc`), volatile MMIO (`SlimeMmioRegion`), checked bit fields, checked tagged union slots (`SlimeUnionSlot`), `_Static_assert` exact-layout checks, compiler barrier, fast inline helpers (`SLIME_PRIM_DEBUG=1` checked / `0` unchecked), and a machine-readable registry of all `18` remaining trusted operations (`slime_prim_obligation_count`, `slime_prim_obligation_at`).

2. **MIR trust-boundary verifier (`crates/slime-mir/src/passes/verify/trust.rs`, `crates/slime-mir/src/passes/verify/mod.rs`).**
   - Reuses `E_BAD_EXTERN_FN` to reject malformed `extern "c"` symbols, `func.extern_c` parameter/return signature mismatches against `ExternFnDef`, `ExternCall` stub parameter/return mismatches, immutable `Slice`/`ScalarRef` borrows targeting `MutPtr<T>` parameters, and slice/ref element or mutability mismatches.

3. **Workspace policy, counts, audit reporting, and `slime verify` (`crates/slime-pkg/src/{manifest.rs,trusted_policy.rs,lib.rs}`, `crates/slime-interop/src/audit.rs`, `crates/slime-cli/src/{commands/verify/mod.rs,commands/audit/mod.rs,v05_cli.rs}`, goldens).**
   - Added `[workspace] forbid_trusted = true` and `[workspace] max_trusted = N` to `Manifest`.
   - Added `verify_trust_path` enforcing `E0221` for untrusted `extern "c"`, raw pointers, `@!trusted`, `links`, native inputs, missing `allow_trusted`, workspace bans, and `max_trusted` caps.
   - Verifies structured `@slime-obligation(...)` comments: static discharge for `alignment`, `atomic_ordering`, `disjoint`, `bitfield`, `exact_layout`, `dma_handoff`, and `union_tag`; witness presence verification in target sources for `init`, `provenance`, `pinning`, `allocator_id`, `volatile`, `inline_asm`, and `ffi_boundary` (reporting `unproven` when a witness is missing).
   - Added `trusted_package_count` and `total_raw_ptr_count` to `AuditReport` (without changing `AuditPackage`), and updated `audit`/`bind` JSON goldens and global `help.txt` golden.
   - Added `slime verify [<file|pkg>] [--strict] [--forbid-trusted] [--json]` (auto-registered via `build.rs`) with matching golden files under `crates/slime-cli/tests/golden/commands/verify/`.

4. **Documentation (`docs/spec/02-memory-and-tables.md` §8).**
   - Documented the freestanding C11 primitive interface, obligation verifier, workspace bans, MIR checks, and marked inline `.slime` `trusted { ... }` block / union / bit-field / inline-assembly syntax as **proposed**.

## Proof-first failing tests & controls (`d224b888` vs `35341d32`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/test_l11_memory.c -o /tmp/l13_ctrl_mem && /tmp/l13_ctrl_mem
test -f runtime/slime-rt-c/slime_primitives.h && echo "EXISTS" || echo "MISSING: runtime/slime-rt-c/slime_primitives.h"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --test l13_verify_trust --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l13_trusted_primitives --no-fail-fast
```

Pre-fix observed results:
- C control `test_l11_memory.c`: `All L11 memory resource tests passed (swept 9 fault points).`
- `runtime/slime-rt-c/slime_primitives.h`: `MISSING`.
- `slime-mir --test l13_verify_trust`: `1 passed; 4 failed` (`control_valid_extern_fn_and_extern_call_verify` passed; malformed symbol, mismatched `func.extern_c` signature, immutable slice to `MutPtr`, and `ScalarRef` mismatch were silently accepted).
- `slime-cli --test l13_trusted_primitives`: `1 passed; 2 failed` (`control_safe_package_checks_and_untrusted_extern_rejected` passed; `slime verify` returned `unknown subcommand 'verify'`, and `[workspace] forbid_trusted = true` was not enforced).

## Post-fix verification commands & results

### macOS ARM64 C11, sanitizers, freestanding, C++17, and `-O2` benchmarks

```sh
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -Iruntime/slime-rt-c -c runtime/slime-rt-c/slime_primitives.c -o /tmp/l13_c/slime_primitives_fs.o
test -z "$(nm -u /tmp/l13_c/slime_primitives_fs.o)"
clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -Iruntime/slime-rt-c -x c++ runtime/slime-rt-c/slime_primitives.h
clang -std=c11 -O2 -DSLIME_PRIM_DEBUG=1 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/test_l13_primitives.c -o /tmp/l13_c/t_prim_dbg && /tmp/l13_c/t_prim_dbg
clang -std=c11 -O2 -DSLIME_PRIM_DEBUG=0 -DNDEBUG -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/test_l13_primitives.c -o /tmp/l13_c/t_prim_rel && /tmp/l13_c/t_prim_rel
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/test_l13_primitives.c -o /tmp/l13_c/t_prim_asan && /tmp/l13_c/t_prim_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/test_l13_systems.c -o /tmp/l13_c/t_sys_asan && /tmp/l13_c/t_sys_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=thread -fno-omit-frame-pointer -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/test_l13_systems.c -pthread -o /tmp/l13_c/t_sys_tsan && /tmp/l13_c/t_sys_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/bench_l13_systems.c -o /tmp/l13_c/bench_sys && /tmp/l13_c/bench_sys
```

Observed results (macOS ARM64):
- Standalone freestanding `nm -u`: empty (zero undefined symbols); C++17 header check: OK.
- `test_l13_primitives.c`: passed under `SLIME_PRIM_DEBUG=1`, `SLIME_PRIM_DEBUG=0`, and ASan+UBSan (`18 obligations registered`).
- `test_l13_systems.c` (external arena + OOM sweep + typed init + pin + provenance revocation, SPSC ring + `UINT32_MAX` rollover + 2-thread concurrency + DMA handoff/cancel/reclaim, 4-level page table, simulated 16550 UART driver): passed under ASan+UBSan (0 leaks) and TSan (0 data races).

### Linux x86-64 (`boat.dev`, sandbox `bx_54zgpasy` deleted)

```sh
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -I. -c slime_primitives.c -o slime_primitives_fs.o
test -z "$(nm -u slime_primitives_fs.o)"
clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -I. -x c++ slime_primitives.h
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -DSLIME_PRIM_DEBUG=1 -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all -I. slime_rt.c slime_primitives.c test_l13_primitives.c -o t_prim_asan && ./t_prim_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all -I. slime_rt.c slime_primitives.c test_l13_systems.c -pthread -o t_sys_asan && ./t_sys_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=thread -fno-omit-frame-pointer -I. slime_rt.c slime_primitives.c test_l13_systems.c -pthread -o t_sys_tsan && ./t_sys_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -I. slime_rt.c slime_primitives.c bench_l13_systems.c -o bench_sys && ./bench_sys
boat delete --yes bx_54zgpasy
```

Observed results (Linux x86-64):
- Standalone freestanding `nm -u`: empty; C++17 header check: OK.
- `t_prim_asan` (`18 obligations registered`), `t_sys_asan`, and `t_sys_tsan`: all passed with zero errors/leaks/races.
- Sandbox `bx_54zgpasy` deleted (`No sandboxes.`).

### Paired `-O2` systems benchmarks (equal checksums verified)

| System | macOS plain C | macOS `slime_prim` | macOS ratio | Linux plain C | Linux `slime_prim` | Linux ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `allocator` | `0.31 ns/op` | `0.72 ns/op` | `2.312x` | `0.36 ns/op` | `1.00 ns/op` | `2.766x` |
| `lockfree_spsc` | `1.79 ns/op` | `1.79 ns/op` | `0.997x` | `0.50 ns/op` | `0.53 ns/op` | `1.047x` |
| `page_table` | `0.15 ns/op` | `0.16 ns/op` | `1.027x` | `0.21 ns/op` | `0.23 ns/op` | `1.082x` |
| `serial_mmio` | `0.14 ns/op` | `0.24 ns/op` | `1.706x` | `0.20 ns/op` | `0.23 ns/op` | `1.165x` |

Note: `allocator` (`slime_prim_bump_alloc_fast` updating `bump->offset`/`bump->high_water` across `uint8_t *` writes) reloads struct fields under C11 char-aliasing rules compared with the local register cursor in `bench_alloc_plain`; `serial_mmio` similarly reloads `region->base` across `volatile uint8_t` writes on ARM64.

### Rust tests, Clippy, docs, and plan verification (post-merge with `9b0c4cab` + `bd814341`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --lib --test l13_verify_trust --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --lib --test l13_workspace_policy --test t23_pkg_trust --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test bind_and_audit --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l13_trusted_primitives --test cli_command_goldens --test cli_registry_contract --test t13_bind_audit --test t13b_cli_links_e2e --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration..HEAD
```

Observed results:
- `slime-mir`: lib `18/18`, `l13_verify_trust` `5/5`.
- `slime-pkg`: lib `3/3`, `l13_workspace_policy` `3/3`, `t23_pkg_trust` `4/4`.
- `slime-interop`: `bind_and_audit` `5/5`.
- `slime-cli`: `l13_trusted_primitives` `4/4`, `cli_command_goldens` `2/2`, `cli_registry_contract` `3/3`, `t13_bind_audit` `1/1`, `t13b_cli_links_e2e` `5/5`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: `0` warnings, `0` errors.
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.`
- `git diff --check origin/v0.1.0/integration..HEAD`: clean; zero personal home-directory paths in diff or evidence.

## Paired release size and performance (`bd814341` base vs L13 head, equal 45-char checkout paths)

```sh
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l13_head_perf.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l13_base_perf.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/l13_base_perf.json --out /tmp/l13_compare.json --max-growth-pct 2
```

| Metric | Base (`bd814341`) | Head (L13) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `31,223,648` B | `31,295,648` B | **`+0.231%`** (`<= +1.00%`) |
| `hello.binary_bytes` | `33,528` B | `33,528` B | **`+0.000%`** |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` B | `172,312` B | **`+0.000%`** |
| `order_service.binary_bytes` | `273,096` B | `273,096` B | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033` B | `29,033` B | **`+0.000%`** |
| `order_service.cache_bytes` | `158,364` B | `158,364` B | **`+0.000%`** |
| `shop.cache_bytes` | `45,052` B | `45,059` B | **`+0.016%`** (all 8 `object_bytes` identical) |
| `hello.check_ms` | `4.73` ms | `5.08` ms (compare) / `4.18` ms (run 1) | `ci_perf_guard: OK` |
| `dispatch.check_ms` | `13.85` ms | `11.99` ms (compare) / `12.46` ms (run 1) | `ci_perf_guard: OK` |
| `shop.check_ms` | `13.51` ms | `13.56` ms (compare) / `13.66` ms (run 1) | `ci_perf_guard: OK` |
| `order_service.check_ms` | `24.46` ms | `23.62` ms (compare) / `23.33` ms (run 1) | `ci_perf_guard: OK` |

`ci_perf_guard.py --max-growth-pct 2` exited `0` (`ci_perf_guard: OK`).

## Disclosed open items (honest gaps)

- **Inline `.slime` surface syntax (raised bar):** `trusted { ... }` blocks, native `.slime` union declarations, bit-field syntax, and inline assembly syntax in `.slime` remain **proposed** (frontend files were owned by `D03` at claim time and are currently owned by `L08`). Delivered L13 primitives live in `runtime/slime-rt-c/slime_primitives.{h,c}`, `slime-mir` verifier, `slime-pkg` workspace policy/obligation checker, `slime audit` counts, and `slime verify`.
- **Single-file witness resolution:** running `slime verify runtime/slime-rt-c/slime_primitives.h` discharges all static obligations with `0` failures, while runtime-checked obligations whose witnesses live in sibling `test_l13_primitives.c` report `unproven` unless verified within a package containing those test files.
- **Benchmark TBAA delta:** `allocator` (`2.312x` macOS, `2.766x` Linux) and ARM64 `serial_mmio` (`1.706x` macOS, `1.165x` Linux) show pointer-aliasing field reloads compared with register-local plain C loops; `lockfree_spsc` (`0.997x` / `1.047x`) and `page_table` (`1.027x` / `1.082x`) match C closely.
- **Cross-platform & full scorecard campaigns:** Windows CI/hardware runs, quiet-machine `A17` timing sweeps, and full `A01`–`A04`/`A14` scorecard campaigns were not executed in this session.
