# L13 — Support trusted systems primitives

**Agent:** `l13-builder`
**Base:** `v0.1.0/integration` at `35341d326ae575dc8152c2d23abcff94ca47084b` (merged latest `origin/v0.1.0/integration` `03bd65e1c133f176158508e2a5a7609de8100ef7` incl. `L09`, `D03`, `G01`, `S03`)
**Work branch:** `v0.1.0/work/L13-support-trusted-systems-primitives`
**Proof-first failing commit:** `d224b88852bb92bc4b3f35e382be66c38f144d73`
**Round 1 implementation / submission:** `d45efa49` (merged `03bd65e1` at `fec055679027f51fb84d2ce99bce5ddcabf186d8`; evidence `cceda46d20c39132a053a7dafe6b80fda02b8593`)
**Round 2 tested code commit:** `70214da231ec41670f0afa00f1bb3adbe24cf7f0`
**Host / toolchain (local):** macOS `27.3.1` (`arm64`, 18 CPUs), `rustc 1.100.1`, `cargo 1.100.1`, `Homebrew clang version 23.1.8`, `Python 3.15.3`
**Host / toolchain (Linux `boat.dev`):** `Linux 7.0.0-44-generic` (`x86_64`), `Ubuntu clang version 23.1.8` (sandbox `bx_dx7s8mgc` deleted after run; `No sandboxes.`)

## Summary of root-cause changes

1. **Freestanding C11 explicit low-level primitives (`runtime/slime-rt-c/slime_primitives.h`, `runtime/slime-rt-c/slime_primitives.c`).**
   - Separate TU so `runtime/slime-rt-c/slime_rt.c` stays unchanged and guarded binaries grow by `+0 B`.
   - Zero libc imports under `-DSLIME_FREESTANDING -ffreestanding` (`nm -u` empty on both macOS ARM64 and Linux x86-64), zero process-global mutable state, C++17 clean.
   - Implements explicit non-zero allocator identity (`SlimeAllocId`), power-of-2 alignment and overflow-safe `align_up`, overflow-safe disjoint range checks/splits/copies (`SlimeByteRange`), zero-heap generational provenance table with permanent retirement on `UINT32_MAX`, hierarchical ancestor-chain `pin`/`unpin`, and multi-pass descendant revocation (`SlimeProvTable`, `SlimeProvToken`), typed initialization state machine with overflow checks and rollback (`SlimeInitSlot`), C11 atomic memory-order validation and freestanding atomics (`SlimeMemOrder`), atomic DMA handoff state machine with pinning, `RELEASE`/`ACQUIRE` fences, exclusive CPU lockout while submitted, exact sequence matching, cancellation, and exact submitted-pin-address reclaim (`SlimeDmaDesc`), value-passed volatile MMIO (`SlimeMmioRegion`), checked bit fields, checked tagged union slots (`SlimeUnionSlot`), `_Static_assert` exact-layout checks, compiler barrier, `SLIME_PRIM_DEBUG=1` trapping fast inline helpers (`SLIME_PRIM_TRAP()`), trapping `SLIME_PRIM_MUST(NULL, ...)` fallback, register-local `slime_prim_bump_next_offset`, and a machine-readable registry of all `19` remaining trusted operations (`slime_prim_obligation_count`, `slime_prim_obligation_at`).

2. **MIR trust-boundary verifier (`crates/slime-mir/src/passes/verify/trust.rs`, `crates/slime-mir/src/passes/verify/mod.rs`).**
   - Reuses `E_BAD_EXTERN_FN` to reject malformed `extern "c"` symbols (incl. empty `""`, `"."`, and leading `.` symbols), `func.extern_c` parameter/return signature mismatches against `ExternFnDef`, `ExternCall` stub parameter/return mismatches, `ExternArgMode::Direct` parameter type mismatches, non-`Type::U64` backing parameters for `ExternArgMode::Slice`/`ScalarRef`, immutable `Slice`/`ScalarRef` borrows targeting `MutPtr<T>` parameters, and slice/ref element or mutability mismatches.

3. **Workspace policy, counts, audit reporting, and `slime verify` (`crates/slime-pkg/src/{manifest.rs,trusted_policy.rs,trust.rs,lib.rs}`, `crates/slime-interop/src/audit.rs`, `crates/slime-cli/src/{commands/verify/mod.rs,commands/audit/mod.rs,v05_cli.rs}`, goldens).**
   - Added `[workspace] forbid_trusted = true` and `[workspace] max_trusted = N` to `Manifest`, enforced in both `slime verify` and `verify_package_permissions` (`slime check`/`build`/`run`/`test`/`add`).
   - Non-virtual root workspaces verify both the root package (filtering out child workspace member paths) and every declared workspace member (canonical-deduplicated).
   - Exhaustive AST scanning across all `ItemKind`/`StmtKind`/`ExprKind` variants (incl. `Cast`, `Call`/`MethodCall` turbofish & args, `Capability`, `WorkgroupVar`, `Closure`, `StructLit`, `ComptimeFor`, `FormatString`, `WherePredicate`, `GenericParam`).
   - Structured `@slime-obligation(...)` verification with UTF-8 `chars()` parsing, trailing inline comment support, duplicate-key rejection, unterminated-quote rejection, `op=fence`, comment-stripped Slime witness scanning, definition-only C witness matching (rejecting prototypes and call sites), balanced-paren `_Static_assert`/`static_assert` `sizeof(...) == N` extraction, and honest status labels (`proven`, `declared_valid`, `runtime_checked`, `unproven`, `failed`).
   - `slime audit` recursively scans `rp.source_snapshot()` (covering nested `src/` subdirectories), recursively classifies compound pointer types (`MutPtr` > `Callback` > `ConstPtr`), and reports `trusted_package_count` and `total_raw_ptr_count` on `AuditReport` (without changing `AuditPackage`).
   - Added `slime verify [<file|pkg>] [--strict] [--forbid-trusted] [--json]` (auto-registered via `build.rs`) with matching golden files under `crates/slime-cli/tests/golden/commands/verify/`.

4. **Documentation (`docs/spec/02-memory-and-tables.md` §8).**
   - Documented the freestanding C11 primitive interface (`19` obligations), honest obligation verifier statuses, workspace ban enforcement across `verify_package_permissions` and `slime verify`, MIR checks, and marked inline `.slime` `trusted { ... }` block / union / bit-field / inline-assembly syntax as **proposed**.

## Round 1 -> Round 2 review defects resolved (all 13 + benchmark gap)

1. **`slime_prim_bump_alloc_fast` null/align/overflow (`slime_primitives.h`):** rejects `NULL` base, non-power-of-2 alignment, misalignment, and address overflow via `slime_prim_addr_overflows` (trapping under `SLIME_PRIM_DEBUG=1`, eliminating UBSan null-offset UB and forged `0x10`).
2. **TSan race on `SlimeDmaDesc.state` (`slime_primitives.c`):** atomic acquire/release/CAS transitions on `state` and release-ordered `bytes_transferred` using freestanding-safe `__atomic_*`; verified with new concurrent `dma_cpu_poller` vs `dma_device_completer` TSan test.
3. **Provenance hierarchy & slot leak (`slime_primitives.{h,c}`):** added `parent_slot`/`parent_gen`/`has_parent`; `resolve_prov`/`pin`/`unpin` walk and validate the full ancestor chain before mutating; 3-pass `prov_revoke` marks descendants `alive = 2` before clearing so slot ordering never hides grandchildren and reclaims all descendants (`live_count` drops to `0`).
4. **DMA handoff safety (`slime_primitives.{h,c}`):** `dma_prepare` refuses `DEVICE_SUBMITTED` (`DMA_BUSY`) and pinned descriptors (`PINNED`); `dma_submit` records `submitted_pin_addr`; `dma_reclaim` requires exact submitted `SlimePin` pointer match.
5. **Typed init & union state/overflow (`slime_primitives.c`):** `init_begin` rejects `VALID` (`ALREADY_INIT`) and checks `range_overflows`; `init_fail` allows only `UNINIT -> FAILED`; `union_init` checks `range_overflows`.
6. **Debug fast paths & `SLIME_PRIM_MUST` (`slime_primitives.h`):** added `SLIME_PRIM_DEBUG=1` trapping checks (`SLIME_PRIM_TRAP()`) to `atomic_*_fast`, `bf_{get,set}_u64_fast`, `bump_alloc_fast`, and `mmio_{read,write}_u8_fast`; `SLIME_PRIM_MUST(NULL, ...)` now traps; 4 `fork()`+`waitpid()` trap tests verify actual trap termination.
7. **Registry count drift (`slime_primitives.c`):** added `prim.exact_layout_union_slot` to `g_slime_prim_obligations[]`; registry count and header annotation count are both **`19`**.
8. **Workspace ban enforcement outside `slime verify` (`crates/slime-pkg/src/trust.rs`):** added `enforce_enclosing_workspace_trust_policy` inside `verify_package_permissions_with_files` (verified with `slime check` failing under `[workspace] forbid_trusted = true`).
9. **Non-virtual root workspace members (`crates/slime-pkg/src/trusted_policy.rs`):** verifies both root package (filtering child member directories so member files are never double-counted or misattributed) and all declared `workspace_members`.
10. **Obligation parsing, witness spoofing & honest status (`crates/slime-pkg/src/trusted_policy.rs`):** UTF-8 `chars()` parsing, duplicate-key and unterminated-quote rejection, trailing inline comment parsing, `op=fence`, comment-stripped Slime witnesses, definition-only C witnesses (rejecting prototypes and call sites), balanced-paren `_Static_assert`/`static_assert` `sizeof(...) == N` extraction, and `declared_valid` vs `proven` separation (`declared_valid_count` added to `slime verify --json` and goldens).
11. **Exhaustive AST scan (`crates/slime-pkg/src/trusted_policy.rs`):** scans every `ItemKind`/`StmtKind`/`ExprKind` variant (`Cast`, `Call`, `MethodCall` turbofish & args, `Capability`, `WorkgroupVar`, `WherePredicate`, `GenericParam`, `StructLit`, `Closure`, `ComptimeFor`, `FormatString`, etc.).
12. **`slime audit` recursive scan & compound pointers (`crates/slime-cli/src/v05_cli.rs`):** iterates `rp.source_snapshot()` (finds `src/sub/ffi.slime`) and recursively classifies `Option<MutPtr<u8>>` and nested compound types via `merge_ptr_kind`.
13. **MIR verifier gaps (`crates/slime-mir/src/passes/verify/trust.rs`):** rejects empty and leading-`.` symbols, validates `ExternArgMode::Direct` `param.ty == ext.params[i]`, and requires `Type::U64` backing for `Slice`/`ScalarRef`.
14. **Benchmark speed gap (`slime_primitives.h`, `bench_l13_systems.c`):** added register-local `slime_prim_bump_next_offset` (`restrict`) and value-passed `SlimeMmioRegion`, and passed runtime `bump.cap` to `bench_alloc_plain` for an apples-to-apples comparison (closing macOS `allocator` `2.312x -> 1.002x`, macOS `serial_mmio` `1.706x -> 1.020x`, Linux `allocator` `2.766x -> 1.292x`, Linux `serial_mmio` `1.165x -> 0.845x`).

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

## Round 2 verification commands & results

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
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c runtime/slime-rt-c/slime_rt.c runtime/slime-rt-c/slime_primitives.c runtime/slime-rt-c/bench_l13_systems.c -o /tmp/l13_r2_bench && /tmp/l13_r2_bench
```

Observed results (macOS ARM64):
- Standalone freestanding `nm -u`: empty (zero undefined symbols); C++17 header check: OK.
- `test_l13_primitives.c`: passed under `SLIME_PRIM_DEBUG=1` (incl. 4 forked trap checks), `SLIME_PRIM_DEBUG=0`, and ASan+UBSan (`19 obligations registered`).
- `test_l13_systems.c`: passed under ASan+UBSan (0 leaks) and TSan (0 data races incl. concurrent `dma_cpu_poller` / `dma_device_completer`).

### Linux x86-64 (`boat.dev`, sandbox `bx_dx7s8mgc` deleted)

```sh
clang -std=c11 -Os -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -I. -c slime_primitives.c -o slime_primitives_fs.o
test -z "$(nm -u slime_primitives_fs.o)"
clang++ -std=c++17 -Wall -Wextra -Werror -fsyntax-only -I. -x c++ slime_primitives.h
clang -std=c11 -O2 -DSLIME_PRIM_DEBUG=1 -Wall -Wextra -Werror -pedantic -I. slime_rt.c slime_primitives.c test_l13_primitives.c -o t_prim_dbg && ./t_prim_dbg
clang -std=c11 -O2 -DSLIME_PRIM_DEBUG=0 -DNDEBUG -Wall -Wextra -Werror -pedantic -I. slime_rt.c slime_primitives.c test_l13_primitives.c -o t_prim_rel && ./t_prim_rel
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -DSLIME_PRIM_DEBUG=1 -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all -I. slime_rt.c slime_primitives.c test_l13_primitives.c -o t_prim_asan && ./t_prim_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all -I. slime_rt.c slime_primitives.c test_l13_systems.c -pthread -o t_sys_asan && ./t_sys_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=thread -fno-omit-frame-pointer -I. slime_rt.c slime_primitives.c test_l13_systems.c -pthread -o t_sys_tsan && ./t_sys_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -I. slime_rt.c slime_primitives.c bench_l13_systems.c -o bench_sys && ./bench_sys
boat delete --yes bx_dx7s8mgc
```

Observed results (Linux x86-64):
- Standalone freestanding `nm -u`: empty; C++17 header check: OK.
- `t_prim_dbg`, `t_prim_rel`, `t_prim_asan` (`19 obligations registered`), `t_sys_asan`, and `t_sys_tsan`: all passed with zero errors/leaks/races.
- Sandbox `bx_dx7s8mgc` deleted (`No sandboxes.`).

### Paired `-O2` systems benchmarks (equal checksums verified)

| System | macOS plain C | macOS `slime_prim` | macOS ratio | Linux plain C | Linux `slime_prim` | Linux ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `allocator` | `0.61 ns/op` | `0.62 ns/op` | `1.002x` | `0.51 ns/op` | `0.66 ns/op` | `1.292x` |
| `lockfree_spsc` | `1.70 ns/op` | `1.73 ns/op` | `1.017x` | `0.53 ns/op` | `0.49 ns/op` | `0.927x` |
| `page_table` | `0.15 ns/op` | `0.15 ns/op` | `1.011x` | `0.23 ns/op` | `0.25 ns/op` | `1.067x` |
| `serial_mmio` | `0.13 ns/op` | `0.13 ns/op` | `1.020x` | `0.19 ns/op` | `0.16 ns/op` | `0.845x` |

Note: `bench_l13_systems.c` uses `slime_prim_bump_next_offset` (`restrict`), value-passed `SlimeMmioRegion`, and passes runtime `bump.cap` to `bench_alloc_plain` so neither loop receives an unfair compile-time `sizeof(abuf)` constant-folding advantage.

### Rust tests, CLI self-check, Clippy, docs, and plan verification (`70214da2`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --lib --test l13_verify_trust --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --lib --test l13_workspace_policy --test t23_pkg_trust --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test bind_and_audit --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l13_trusted_primitives --test cli_command_goldens --test cli_registry_contract --test t13_bind_audit --test t13b_cli_links_e2e --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo run --locked -p slime-cli --bin slime -- verify runtime/slime-rt-c/slime_primitives.h --json
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration..HEAD
```

Observed results:
- `slime-mir`: lib `18/18`, `l13_verify_trust` `6/6`.
- `slime-pkg`: lib `3/3`, `l13_workspace_policy` `5/5`, `t23_pkg_trust` `4/4`.
- `slime-interop`: `bind_and_audit` `5/5`.
- `slime-cli`: `l13_trusted_primitives` `5/5`, `cli_command_goldens` `2/2`, `cli_registry_contract` `3/3`, `t13_bind_audit` `1/1`, `t13b_cli_links_e2e` `5/5`.
- `slime verify runtime/slime-rt-c/slime_primitives.h --json`: `total_obligations: 19`, `proven_count: 2` (`prim.exact_layout_header`, `prim.exact_layout_union_slot` matched `_Static_assert`), `declared_valid_count: 11`, `runtime_checked_count: 0`, `unproven_count: 6`, `failed_count: 0`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: `0` warnings, `0` errors.
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.`
- `git diff --check origin/v0.1.0/integration..HEAD`: clean; zero personal home-directory paths in diff or evidence.

## Paired release size and performance (`03bd65e1` base vs L13 Round 2 `70214da2`, equal 45-char checkout paths)

```sh
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l13_r2_head.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/l13_r2_base.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/l13_r2_base.json --out /tmp/l13_r2_compare.json --max-growth-pct 2
```

| Metric | Base (`03bd65e1`) | Head (L13 Round 2) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `31,399,328` B | `31,489,216` B | **`+89,888 B (+0.286%)`** (`<= +1.00%`) |
| `hello.binary_bytes` | `33,528` B | `33,528` B | **`+0.000%`** |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` B | `172,312` B | **`+0.000%`** |
| `order_service.binary_bytes` | `290,072` B | `290,072` B | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033` B | `29,033` B | **`+0.000%`** |
| `order_service.cache_bytes` | `158,364` B | `158,364` B | **`+0.000%`** |
| `shop.cache_bytes` | `45,052` B | `45,059` B | **`+7 B (+0.016%)`** (all 8 `object_bytes` identical) |
| `hello.check_ms` | `4.20` ms | `4.49` ms (compare) / `5.33` ms (run 1) | `ci_perf_guard: OK` |
| `dispatch.check_ms` | `12.58` ms | `11.73` ms (compare) / `13.16` ms (run 1) | `ci_perf_guard: OK` |
| `shop.check_ms` | `13.77` ms | `13.68` ms (compare) / `17.05` ms (run 1) | `ci_perf_guard: OK` |
| `order_service.check_ms` | `22.76` ms | `25.70` ms (compare) / `25.69` ms (run 1) | `ci_perf_guard: OK` |

`ci_perf_guard.py --max-growth-pct 2` exited `0` (`ci_perf_guard: OK`). Note: `order_service.check_ms` variation occurred alongside concurrent multi-agent builds on the host; `compiler_bytes` and all guarded binary/cache sizes are deterministic.

## Disclosed open items (honest gaps)

- **Inline `.slime` surface syntax (raised bar):** `trusted { ... }` blocks, native `.slime` union declarations, bit-field syntax, and inline assembly syntax in `.slime` remain **proposed** (frontend files were owned by `D03` at claim time and are currently owned by `L08`). Delivered L13 primitives live in `runtime/slime-rt-c/slime_primitives.{h,c}`, `slime-mir` verifier, `slime-pkg` workspace policy/obligation checker, `slime audit` counts, and `slime verify`.
- **`exact_layout` `_Static_assert` scope:** `slime verify` binds `exact_layout` `size=S` to `_Static_assert(sizeof(...) == S)` / `static_assert(sizeof(...) == S)`; it does not yet parse `_Alignof(...) == A` assertions.
- **Single-file witness resolution:** running `slime verify runtime/slime-rt-c/slime_primitives.h` reports `proven_count: 2`, `declared_valid_count: 11`, and `unproven_count: 6` (`failed_count: 0`) because the 6 runtime-checked witness functions live in sibling `test_l13_primitives.c` rather than the single header file.
- **Linux `allocator` microbenchmark ratio:** `1.292x` (`0.51` vs `0.66 ns/op`) on Linux x86-64; macOS ARM64 is `1.002x` (`0.61` vs `0.62 ns/op`), and the other 3 systems are `0.845x`–`1.067x` across both OSes.
- **Cross-platform & full scorecard campaigns:** Windows CI/hardware runs, quiet-machine `A17` timing sweeps, and full `A01`–`A04`/`A14` scorecard campaigns were not executed in this session.
