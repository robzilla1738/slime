# E06 · Can running code be patched in place on every system?

Experiment only. This is not the B04 feature and does not satisfy A29.

## Decision

**Yes, for a function in an executable slot owned by the running program; no, for
rewriting signed Mach-O text in place on macOS.**

- **Linux x86-64:** both work. `mprotect` on a compiled `.text` function succeeds
  and changes its behaviour; a private page toggled RW→RX also works (plain RWX
  `mmap` is allowed here, but the measured path uses the W^X toggle).
- **Windows x86-64:** both work. `VirtualProtect(PAGE_EXECUTE_READWRITE)` on a
  compiled function succeeds; `VirtualAlloc` RWX succeeds; the measured path
  uses `VirtualAlloc` + `VirtualProtect(PAGE_READWRITE ↔ PAGE_EXECUTE_READ)` +
  `FlushInstructionCache`.
- **macOS ARM64:** patching compiled `__TEXT` fails with `EPERM` (errno 13) on a
  normal linker-signed binary. Plain RWX `mmap` also fails `EPERM`. An owned
  `mmap(MAP_JIT)` page with `pthread_jit_write_protect_np` and
  `sys_icache_invalidate` works, both for normal ad-hoc binaries and for a
  hardened-runtime binary signed with `com.apple.security.cs.allow-jit`. A
  hardened-runtime binary **without** `allow-jit` fails `MAP_JIT` with `EINVAL`
  (errno 22).

Across **1,000 edits on each of macOS ARM64 (normal and hardened + allow-jit),
Linux x86-64, and Windows x86-64**, the patched live program produced **zero**
differences from both a freshly compiled native shared library and an
independent C interpreter of the edit (8 input pairs per edit, 8,000 comparisons
per run). The same program detects stale code: before each patch, the previous
body differs from the fresh build on all 1,000 edits (7,676 differing input
pairs out of 8,000).

All raw sample rows are in `results/*.samples.csv`; all summary, probe and
boundary data are in `results/*.json`.

## What the experiment runs

`harness.c` is a running native process with one direct-machine-code function
`uint64_t f(uint64_t a, uint64_t b)` in a fixed 512-byte executable slot.
`run.py` generates the same deterministic 1,000-edit fixture (`edits.txt`, seed
`0xE06`), builds a **fresh native shared library from generated C source for
every edit** with the host compiler, loads each library fresh, and runs one
long-lived harness process over all edits. Each edit has 1–6 operations from 13
scalar integer operations (immediate add/sub/xor/mul, `b` add/sub/xor/mul,
shifts, unsigned min/max, negate); all 13 operations are covered 287–346 times
across the fixture. The direct writer encodes real x86-64 (SysV and Win64) or
AArch64 machine code; no LLVM or linker runs in the timed loop.

For every edit the harness:

1. loads the fresh native build for that edit, runs 8 fixed input pairs through
   it, and compares them with an independent interpreter (`fresh_oracle` must be
   zero);
2. calls the **previous** live body on the same inputs (the failing control);
3. generates new machine-code bytes and patches the same address in place
   through the OS W^X API;
4. immediately calls the patched body and compares with both the fresh build
   and the interpreter.

Timing boundaries: `codegen` ends before the permission toggle; `patch` is the
OS toggle + write + instruction-cache flush + toggle; `call` is 8 calls of the
patched body; `live` = `codegen + patch + call`. `fresh_load` includes the
`dlopen`/`LoadLibraryA` of the fresh build and is deliberately excluded from
`live`; `fresh_call` is its 8 calls. Percentiles are nearest-rank over the
1,000 edit samples.

## Results (exact builds)

All measurements were run from source at commit
`c75b12b00b715ea0a9070585c5e7949b504971fb` (evidence commit follows it).

| Config | Host / compiler | `harness.c` SHA-256 (LF) | Binary SHA-256 | Edits | Patched mismatches | Fresh/oracle mismatches | Stale control detected |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| macOS ARM64 | Apple M1 Pro, macOS 27.3, Apple clang 21.0.0 (21.0.4.1) | `36409cd5…c3612b` | `a367f848…d92050` | 1000 | 0 | 0 | 1000/1000 |
| macOS ARM64 hardened + allow-jit | same, hardened runtime + `allow-jit` (+ `disable-library-validation` for fresh dylibs only) | `36409cd5…c3612b` | `24635f46…e1f74` | 1000 | 0 | 0 | 1000/1000 |
| Linux x86-64 | Boat VM, AMD EPYC, Ubuntu 24.04, gcc 13.3.0 (Ubuntu 13.3.0-6ubuntu2~24.04.1) | `36409cd5…c3612b` | `60d97b6c…c67745` | 1000 | 0 | 0 | 1000/1000 |
| Windows x86-64 | GitHub `windows-latest` (Windows Server 2025, 4 vCPU), MSVC 14.52.37025 | LF-normalized `36409cd5…c3612b`; Windows checkout raw CRLF `8d884a9e…862865f` | `404525f8…161c1` | 1000 | 0 | 0 | 1000/1000 |

`edits.txt` SHA-256: `4e06b100…113739` (LF). Windows checkout converts text files
to CRLF, so its raw file hashes differ; LF-normalized bytes match the measuring
commit exactly, and the binary hashes above are from the actual binaries run.
`run.py` SHA-256: `9d880c87…b553`.

### Patch and live latency, microseconds (n = 1,000 edits per config)

| Config | codegen p50/p95/p99/max | patch p50/p95/p99/max | call p50/p95/p99/max | live p50/p95/p99/max | live total |
| --- | --- | --- | --- | --- | ---: |
| macOS ARM64 normal | 0.166 / 0.333 / 0.375 / 3.292 | 0.667 / 1.125 / 1.250 / 1.500 | 0.125 / 0.292 / 0.375 / 0.500 | 0.917 / 1.666 / 1.876 / 4.001 | 1.031 ms |
| macOS ARM64 hardened + allow-jit | 0.042 / 0.084 / 0.208 / 0.375 | 0.250 / 0.458 / 0.792 / 1.208 | 0.041 / 0.083 / 0.208 / 0.292 | 0.334 / 0.584 / 1.000 / 1.708 | 0.382 ms |
| Linux x86-64 | 0.080 / 0.110 / 0.131 / 0.550 | 2.010 / 3.170 / 6.710 / 13.970 | 0.090 / 0.130 / 0.170 / 7.080 | 2.180 / 3.400 / 6.910 / 14.090 | 2.495 ms |
| Windows x86-64 | 0.100 / 0.200 / 0.200 / 0.400 | 1.800 / 2.000 / 2.300 / 13.300 | 0.100 / 0.200 / 0.200 / 0.200 | 2.000 / 2.300 / 2.600 / 13.700 | 2.039 ms |

The macOS hardened run followed the normal run in the same script invocation
(warm CPU/cache, and `disable-library-validation` sped `dlopen` from ~40.7 ms
p50 to ~0.153 ms p50); the two macOS rows are separate observations, not a
controlled comparison. Linux's patch cost is two `mprotect` syscalls + memcpy;
macOS's is a thread-local JIT write-protect toggle + memcpy + `sys_icache_invalidate`;
Windows's is two `VirtualProtect` calls + memcpy + `FlushInstructionCache`.

### Fresh-build cost (separate from live patch latency)

| Config | Compiler | Fresh compile p50 / p95 / max | Fresh build total (4 parallel jobs) | Fresh load p50 | Generated body size min/p50/max bytes |
| --- | --- | --- | ---: | ---: | --- |
| macOS ARM64 | Apple clang 21 | 187.1 / 277.0 / 485.8 ms | 48.8 s | 40.69 ms | 8 / 44 / 108 |
| Linux x86-64 | gcc 13.3 | 23.7 / 28.7 / 45.8 ms | 6.0 s | 0.015 ms | 13 / 35 / 78 |
| Windows x86-64 | MSVC 14.52 | 110.9 / 132.4 / 181.8 ms | 28.6 s | 0.241 ms | 13 / 35 / 78 |

### OS permission probes (raw numbers in `results/*.json`)

| Config | Compiled `.text` in-place patch | `plain RWX` page | Owned-page patch | Hardened no-entitlement | Hardened + allow-jit |
| --- | --- | --- | --- | --- | --- |
| macOS ARM64 | **denied**, `mprotect(RWX)` errno 13; before == after | denied errno 13 | `MAP_JIT` OK; 3+4=7; patched=45 | `MAP_JIT` fails errno 22 | `MAP_JIT` works; patched=45 |
| Linux x86-64 | OK; before 2087528216623933828 → after 45 | allowed | `mmap RW→RX` OK; 3+4=7; patched=45 | n/a | n/a |
| Windows x86-64 | OK; `VirtualProtect` succeeds; before 2087528216623933828 → after 45 | `VirtualAlloc` RWX allowed | `VirtualAlloc` RW→RX OK; 3+4=7; patched=45 | n/a | n/a |

### Failures and controls

- **Failing control (stale code):** before every patch, calling the existing
  slot produced a result different from the fresh build for that edit on every
  one of the 1,000 edits (7,676 of 8,000 input pairs differed on every config).
  This proves the harness sees the change and does not pass by stale execution.
- **Failing control (OS policy):** macOS compiled `.text` patch is denied
  (`mprotect` errno 13), and macOS hardened runtime without `allow-jit` rejects
  `MAP_JIT` (errno 22).
- **Passing control:** fresh native build agrees with the independent
  interpreter on all 8,000 input pairs per config
  (`fresh_oracle_mismatches = 0`), and the patched live body agrees with both
  on all 8,000 (`patched_mismatches = 0`). Linux/Windows compiled `.text`
  probes and all owned-page probes return the expected changed value (45).

## Fallback

If a system forbids writable/executable memory or `MAP_JIT`, use the existing
fast Cranelift JIT for development builds. On this Mac, the existing
`LiveSession` hot-swap test (run with the documented workspace environment):

```
cargo test -p slime-cranelift --test differential \
  live_hot_swap_latency_state_preservation_and_rollback -- --nocapture
```

passes with warm single-function hot-swap latency n=10 min 0.037 ms, median
0.044 ms, max 0.135 ms, with state preservation and transactional rollback;
the captured output is `results/macos-arm64-cranelift-fallback.txt`. Important
limit: Cranelift also needs executable memory, so on a hardened macOS app it
needs the same `com.apple.security.cs.allow-jit` entitlement (or a non-hardened
development build); "fallback" means using the existing JIT instead of adding
a direct writer on that system, not bypassing OS policy. A system that forbids
all executable memory would need an interpreter, which was not measured here.

## Which later orders this changes

- **B04 (directly unblocked):** build the development engine around a direct
  machine-code writer into a program-owned executable slot, not in-place
  rewriting of LLVM/signed compiler text. Toggle W^X with the OS APIs above;
  on macOS allocate `MAP_JIT` once and ship/use the allow-jit entitlement for
  hardened builds; flush the instruction cache on ARM64 and after Windows
  writes. Handle function growth beyond a fixed slot by allocating a new slot
  and updating its call site/dispatch entry at a safe point.
- **A29 / Q08 / V05:** targets are unchanged and still open. This removes the
  small-function OS feasibility risk, but this experiment is not end-to-end
  Slime edit-to-running: no checker, no 95,000-line program, no 100,000 edits,
  and no 50 ms save-to-running claim.
- **A01:** no engine feature changed; the experiment is a standalone harness.

## Reproduce

From the repository worktree root:

```
python3 experiments/v010/e06/run.py
```

This builds the harness with `cc` (or `cl` on Windows), writes exactly 1,000
fresh native libraries, runs the probes and the live loop, and writes
`results/<platform>.json` and `results/<platform>.samples.csv`. On macOS it
also runs the hardened-runtime probes and a 1,000-edit hardened + allow-jit run.
The Linux x86-64 result was produced on a temporary directory of a Linux VM by
copying `harness.c`, `run.py` and `edits.txt` and running `python3 run.py`. The
Windows x86-64 result was produced by `.github/workflows/e06-windows.yml` on
GitHub Actions `windows-latest` using `ilammy/msvc-dev-cmd@v1` and
`python experiments/v010/e06/run.py` (run `52458740229`).

## Files

- `harness.c` — portable (POSIX + Win32) probes, direct x86-64/AArch64 encoder,
  interpreter, W^X patch path and 1,000-edit loop.
- `run.py` — fixture generator, fresh C-build compiler, summaries and macOS
  hardened signing probes.
- `edits.txt` — fixed 1,000-edit input fixture (4e06b100…).
- `results/*.json`, `results/*.samples.csv` — all raw and summarized numbers.
- `results/macos-arm64-cranelift-fallback.txt` — existing fast-JIT fallback test
  output.
- `.github/workflows/e06-windows.yml` — hosted Windows runner for the experiment.
