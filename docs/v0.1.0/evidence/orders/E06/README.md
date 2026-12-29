# E06 evidence · Can running code be patched in place on every system?

**Status:** submitted for independent review. Experiment only; it never counts
as the feature.

**Work branch:** `v0.1.0/work/E06-can-running-code-be-patched-in-place-on`
(base `v0.1.0/next`)

**Measurement source commit:**
`c75b12b00b715ea0a9070585c5e7949b504971fb` (harness.c SHA-256 LF
`36409cd5b22a4203745dddc09177eb2c2ea5accd16711d68081cb9b47cc3612b`,
run.py `9d880c8766d390d32f09a9882bc5e1f9d5deb4c370d2d134f7f3452df904b553`,
edits.txt `4e06b1005b5cc12e1789a4ce21a6b6e48817add1fc5492153acc7c3de8113739`).

**Results commit:** `484d5ed25124ebb4d90952e917449d882ecbc7cd`. This evidence
file is added in the following submission commit; all measured built-binary
hashes are in the result JSON files and linked below.

## Decision

**Yes for a function in an executable slot owned by the running native
program, on macOS ARM64, Linux x86-64 and Windows x86-64. No for patching a
signed compiled Mach-O function in place on macOS.**

- Linux x86-64: compiled `.text` patching via `mprotect` succeeds, and an owned
  page toggled RW→RX works (plain RWX `mmap` is also allowed on this host).
- Windows x86-64: compiled `.text` patching via `VirtualProtect` succeeds, and
  an owned `VirtualAlloc` page toggled RW↔RX with `FlushInstructionCache` works.
- macOS ARM64: compiled `__TEXT` patching fails with `mprotect` `EPERM` (errno
  13) on a normal linker-signed binary; plain RWX `mmap` also fails errno 13.
  An owned `mmap(MAP_JIT)` page with `pthread_jit_write_protect_np` and
  `sys_icache_invalidate` works on a normal binary and on a hardened-runtime
  binary signed with `com.apple.security.cs.allow-jit`. Hardened runtime
  without `allow-jit` fails `MAP_JIT` with `EINVAL` (errno 22).

Therefore B04 should use a direct machine-code writer into a program-owned
executable slot with per-OS W^X toggles (plus `allow-jit` on hardened macOS),
not in-place rewriting of LLVM/signed executable text.

**Fallback:** use the existing fast Cranelift JIT (`LiveSession`) for
development builds on a system that forbids the direct path. Existing test
`live_hot_swap_latency_state_preservation_and_rollback` passed on this Mac:
warm single-function hot-swap n=10, min 0.037 ms, median 0.044 ms, max
0.135 ms, with state preservation and transactional rollback (captured at
`experiments/v010/e06/results/macos-arm64-cranelift-fallback.txt`). Note that
Cranelift also needs executable memory, so hardened macOS needs the same
`allow-jit` entitlement; an all-executable-memory-forbidden system would need
an interpreter, which was not measured.

## Expected and observed results

Expected: on each system, replacing one function body in a running native
program 1,000 times matches a fresh build of each edit (and an independent
oracle) on every tested input, while the unpatched stale body differs.

Observed on all four runs (macOS normal, macOS hardened + allow-jit, Linux,
Windows): **1,000 edits × 8 input pairs = 8,000 comparisons; zero mismatches
against the fresh native build; zero mismatches between fresh build and
interpreter; zero patch failures; stale control detected on 1,000/1,000 edits
(7,676 of 8,000 pairs differed).**

### Exact hosts and tools

- **macOS ARM64:** Apple M1 Pro, macOS 27.3, Apple clang 21.0.0
  (`clang-2100.4.1.1`), Python 3.14.6; normal binary and hardened-runtime
  copies signed ad hoc with and without `com.apple.security.cs.allow-jit`.
- **Linux x86-64:** Boat Linux VM, AMD EPYC, Linux 7.0.0-44-generic, Ubuntu
  24.04, gcc 13.3.0 (`cc (Ubuntu 13.3.0-6ubuntu2~24.04.1) 13.3.0`), Python
  3.12.3.
- **Windows x86-64:** GitHub-hosted `windows-latest` runner (Windows Server
  2025, 4 vCPU, AMD EPYC family), MSVC 14.52.37025 / Visual Studio 18
  Enterprise via `ilammy/msvc-dev-cmd@v1`, Python 3.12.10. The brief explicitly
  allows hosted CI runners in place of a Windows machine.

### Raw timings (µs; n = 1,000 edits; full detail in result JSON/CSV)

| Config | codegen p50/p95/p99 | patch p50/p95/p99 | call p50/p95/p99 | live (codegen+patch+first 8 calls) p50/p95/p99/max | live total | body bytes min/p50/max |
| --- | --- | --- | --- | --- | ---: | --- |
| macOS ARM64 normal | 0.166 / 0.333 / 0.375 | 0.667 / 1.125 / 1.250 | 0.125 / 0.292 / 0.375 | 0.917 / 1.666 / 1.876 / 4.001 | 1.031 ms | 8 / 44 / 108 |
| macOS ARM64 hardened + allow-jit | 0.042 / 0.084 / 0.208 | 0.250 / 0.458 / 0.792 | 0.041 / 0.083 / 0.208 | 0.334 / 0.584 / 1.000 / 1.708 | 0.382 ms | 8 / 44 / 108 |
| Linux x86-64 | 0.080 / 0.110 / 0.131 | 2.010 / 3.170 / 6.710 | 0.090 / 0.130 / 0.170 | 2.180 / 3.400 / 6.910 / 14.090 | 2.495 ms | 13 / 35 / 78 |
| Windows x86-64 | 0.100 / 0.200 / 0.200 | 1.800 / 2.000 / 2.300 | 0.100 / 0.200 / 0.200 | 2.000 / 2.300 / 2.600 / 13.700 | 2.039 ms | 13 / 35 / 78 |

Fresh-build comparison (outside live latency): fresh native shared library
compile p50/p95/max was 187.1/277.0/485.8 ms (macOS), 23.7/28.7/45.8 ms
(Linux), 110.9/132.4/181.8 ms (Windows); total wall for 1,000 parallel jobs (4)
was 48.8 s, 6.0 s and 28.6 s. `dlopen`/`LoadLibrary` of the fresh build was
40.69 ms p50 on macOS normal (0.153 ms on hardened with
`disable-library-validation`), 0.015 ms on Linux, 0.241 ms on Windows. These
fresh-build costs are recorded separately and are not part of `live`.

### Failing and passing controls

- **Failing control (stale body):** before each patch, calling the existing
  slot differs from the fresh build for that edit on all 1,000/1,000 edits
  (7,676 differing input pairs out of 8,000) on macOS, Linux and Windows.
- **Failing control (OS policy):** macOS compiled-text patch fails with
  `mprotect` `EPERM` errno 13 (before/after value unchanged); macOS hardened
  runtime without `allow-jit` fails `MAP_JIT` errno 22.
- **Passing control:** a separate probe changes a tiny function from `a+b`
  (returns 7 for 3,4) to `a+42` (returns 45) in the owned page on all systems;
  Linux/Windows also patch a compiled function in place from before
  `2087528216623933828` to 45 with the same probe. Fresh native build agrees
  with the independent C interpreter on all 8,000 inputs per run.

## Exact commands

From the repository worktree root (with the documented swarm build
environment), on macOS ARM64:

```
python3 experiments/v010/e06/run.py
```

On the Linux VM, the same three files (`harness.c`, `run.py`, `edits.txt`)
were copied to a temporary directory and `python3 run.py` was run there. On
Windows, `.github/workflows/e06-windows.yml` ran `python
experiments/v010/e06/run.py` on `windows-latest` after `ilammy/msvc-dev-cmd@v1`
(run `52458740229`, success; raw artifact copied into
`experiments/v010/e06/results/windows-x86_64.{json,samples.csv}`). The macOS
fallback test command is in
`experiments/v010/e06/results/macos-arm64-cranelift-fallback.txt`.

Compile check: `cc -O2 -Wall -Wextra` built `harness.c` with no warnings on
macOS and Linux; `python3 -m py_compile` passed; `swarm.py verify` passed.
`bash tools/ci.sh` was not run because no Rust/compiler/runtime file changed.
No engine was changed (standalone C/Python experiment): VM, JIT, native, Wasm
and GPU outputs are untouched.

## Costs

- Code mapping: one page (4 KiB Linux/Windows, 16 KiB macOS) plus a 512-byte
  slot; generated bodies are 8–108 bytes (macOS) or 13–78 bytes (Linux/Windows).
- Patch cost (OS W^X toggle + memcpy + icache flush): p50 0.7 µs macOS,
  2.0 µs Linux, 1.8 µs Windows; live codegen+patch+call p50 ≤ 2.2 µs.
- Fresh compile cost is much larger (p50 23.7–187 ms per edit) and is excluded
  from live latency.
- Raw files are small: four sample CSVs (~40 kB each) and result JSON files
  (~6–10 kB each); no large logs were kept outside Git.

## What is still not true

- This is one fixed scalar function (1–6 arithmetic ops, no calls, loops,
  memory, objects, closures, traps or concurrency) in a 512-byte slot. It does
  not measure a 95,000-line Slime program, checker/lowering time, function
  growth beyond the slot, or 100,000 edits.
- Patching happens on one thread between calls; concurrent execution during a
  patch, signals/unwinding and safe-point/epoch retirement were not tested.
- The fresh comparison is a freshly compiled native shared library loaded
  fresh for each edit (prebuilt before the live loop), not a whole-program
  rebuild; compile and load costs are reported separately.
- macOS hardened full run uses `disable-library-validation` only so the
  experiment can `dlopen` the 1,000 fresh comparison dylibs; the allow-jit
  probes (`hardened_noent` / `hardened_allowjit`) show the patching permission
  independently. The hardened run is a separate observation after the normal
  run, not a controlled performance comparison.
- macOS hardened runtime without `allow-jit` forbids `MAP_JIT` (and therefore
  both the direct writer and the Cranelift fallback); an interpreter path for
  such a system was not measured.
- Only macOS ARM64, Linux x86-64 and Windows x86-64 were run. Other
  architectures (macOS x86-64, Linux ARM64, Windows ARM64) are not measured.
  Windows used the brief-allowed hosted runner, not physical Windows hardware.
- Windows raw source hashes differ because the checkout converts LF to CRLF;
  LF-normalized hashes match the measurement commit. The actual binary hashes
  in each result JSON identify the exact builds.
- **A29 remains fully open:** this does not claim <50 ms save-to-running at
  95,000 lines, 100,000 edits, or zero differences from a clean check. **A01**
  has no new compiler/runtime defect because no engine changed.

## Later orders affected

- **B04:** use an owned executable slot with direct machine-code writer and
  W^X toggles; on macOS use `MAP_JIT` + `pthread_jit_write_protect_np` and
  include `com.apple.security.cs.allow-jit` for hardened builds; do not plan to
  patch signed `__TEXT` in place; allocate a new slot/update dispatch when a
  body grows; keep the existing Cranelift JIT as fallback where permitted.
- **A29 / Q08 / V05:** targets and limits unchanged; only the OS feasibility
  risk is reduced. End-to-end edit-to-running measurement remains required.
- **A01:** unchanged; no engine or compiler source touched.

## Evidence paths

- Full experiment report, design, raw tables and fallback:
  `experiments/v010/e06/README.md`
- Machine-readable results and raw per-edit samples:
  - `experiments/v010/e06/results/macos-arm64.json` and `.samples.csv`
  - `experiments/v010/e06/results/macos-arm64-hardened-allowjit.json` and `.samples.csv`
  - `experiments/v010/e06/results/linux-x86_64.json` and `.samples.csv`
  - `experiments/v010/e06/results/windows-x86_64.json` and `.samples.csv`
  - `experiments/v010/e06/results/macos-arm64-cranelift-fallback.txt`
- Harness and driver: `experiments/v010/e06/harness.c`,
  `experiments/v010/e06/run.py`, `experiments/v010/e06/edits.txt`
- Hosted Windows runner: `.github/workflows/e06-windows.yml`

**External checks:** none remaining for E06's three named systems under the
brief's hosted-Windows allowance. Physical Windows hardware and other CPU
architectures remain unmeasured and are listed above.
