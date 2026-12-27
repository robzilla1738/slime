# Generated pointwise compute budgets

Every web library built with `--emit-compute` gets a separate `.compute.auto.mjs` module. Import it to price a host-to-host `@cpu_gpu` call. Fixed-backend loaders and resident `runStepsGPU` users keep their existing behavior.

```js
import { loadAdaptiveCompute } from "./maps.compute.auto.mjs";

const map = await loadAdaptiveCompute("scale", {
  minGpuCount: 4096,
  maxSnapshotBytes: 2 * 1024 * 1024,
  maxUploadBytes: 2 * 1024 * 1024,
  maxGpuBufferBytes: 4 * 1024 * 1024,
  maxReadbackBytes: 1024 * 1024,
});
try {
  const a = new Float32Array(100003).fill(2);
  const b = new Float32Array(100003).fill(3);
  for (let i = 0; i < 3; i++) {
    const result = await map.run(a.length, a, b);
    console.log(new Float32Array(result.buffer)[0], map.lastDecision);
  }
} finally {
  map.destroy();
}
```

Use a pure kernel whose numerical contract permits both backends. The first eligible call measures Wasm. With these options the second tries WebGPU, subject to device support and all four byte limits. Later calls use measured cost and periodic drift probes. Each call returns one result. Zero is a valid ceiling. Negative, fractional and unsafe limits fail at load time.

| Option | What the limit covers |
| --- | --- |
| `maxSnapshotBytes` | Host-side recovery copy of active input spans, including each uniform's full step series once |
| `maxUploadBytes` | All queue writes across the call, including the count and repeated per-step uniform writes for each chunk |
| `maxGpuBufferBytes` | Requested sizes of the retained WebGPU buffers, including inputs, output, count, readback and up to 64 sets of step uniforms |
| `maxReadbackBytes` | Total output bytes mapped for the host across all chunks |

All four ceilings constrain WebGPU eligibility. The snapshot ceiling also constrains optional workers. They do not cap Wasm, process RSS, browser-internal allocations, device padding or pipeline memory. The loader reuses larger buffers for smaller calls. Additional uniform buffers can push a retained pool over budget even when a fresh pool would fit. In that case the operation uses Wasm without increasing the pool. Call `resetDevice` between operations to release the old pool and clear timing history.

Inspect `lastDecision.gpuEstimate` for the proposed snapshot, uploads, readback, buffer bytes, chunk count and rejection reason. Before a device is known, estimates assume only the loader's 16 MiB storage chunk limit. The sidecar recalculates with device limits before submitting GPU work. Actual completed transfers appear as `uploadBytes` and `readbackBytes`. Interrupted GPU transfers are unknown and reported as null. A loss recovery uses the active input snapshot.

`elapsedMs` covers the whole call. `setupMs` isolates worker initialization or first GPU acquisition and compilation. `runMs` includes `snapshotMs` plus `synchronizedMs` on both cold and warm samples. The synchronized interval is host time through completion, including any Wasm retry. These are not hardware shader timestamps.

## Bound CPU scratch and output

Use `objective: "memory"` for a host-to-host map when minimizing adapter
storage matters more than learning the fastest device. The default
`"latency"` policy also respects hard ceilings. Both limits below default
to `Number.MAX_SAFE_INTEGER`.

```js
import { loadAdaptiveCompute } from "./maps.compute.auto.mjs";

const map = await loadAdaptiveCompute("scale", {
  objective: "memory",
  maxCpuScratchBytes: 65536,
  maxOutputBytes: 400012,
});
try {
  const a = new Float32Array(100003).fill(3);
  const b = new Float32Array(100003).fill(2);
  const result = await map.runSteps(a.length, 2, a, b);
  console.log(new Float32Array(result.buffer)[0], map.lastDecision.cpuEstimate);
} catch (error) {
  if (error.code !== "SLIME_COMPUTE_BUDGET") throw error;
  console.error(error.resource, error.requiredBytes, error.limitBytes);
} finally {
  await map.close();
}
```

- `maxCpuScratchBytes` bounds the sum of additional Wasm pages reserved
  for input, output and uniform staging across this loader's scalar, SIMD
  and worker instances. A page is 65,536 bytes. Retained pages count on
  subsequent calls. The loader tiles large scalar maps to fit, keeping
  all steps of each tile together. SIMD and workers become ineligible
  when their additional pages exceed the ceiling. Await `resetWorkers()`
  to release a pool's reservation.
- `maxOutputBytes` bounds the byte length of the final result, on every
  backend. A nonempty call must also fit one scalar record and its
  uniforms for recovery. Infeasible calls reject before dispatch with a
  `RangeError` carrying the fields shown above. `lastDecision` stays null.
- Memory priority uses the smallest page count that can process one
  record, filling each tile within it. For the current host-returning
  maps the scalar path needs no second instance or recovery snapshot.
  It skips calibration, worker setup and GPU acquisition. Cancellation
  discards the private result, including partially completed tiles.
- Inspect `cpuEstimate` for retained, minimum and projected total scratch,
  tile size, tile count and final output bytes. Compare `simdScratchBytes`
  and `workerEstimate.scratchBytes` to see projected totals for those
  paths. `reservedScratchBytes` is the post-call reservation.

These ceilings cover adapter-owned growth and the final result. Initial
Wasm stack and data pages, caller-owned inputs, engine allocations,
worker messages and recovery snapshots are outside the scratch count.
Use the separate transfer and snapshot ceilings for those payloads.
Neither limit is a process RSS or browser heap guarantee.

The [Node test](../../../crates/slime-cli/tests/web_workers.mjs) observes
real Wasm memory growth and compares every output byte against an
unrestricted run. The 100,003-element three-step map with two uniform
series used 19 tiles of up to 5,459 elements, grew by one page and
returned 400,012 bytes. One byte below either required limit failed
before any growth. [SIMD tests](../../../crates/slime-cli/tests/web_simd.mjs)
check the two-instance boundary.

## Choose by calibrated energy

Use `objective: "energy"` only with a host-provided, calibrated cumulative
joule counter. The following adapter assumes a synchronous instrument
with an independently recorded calibration, a documented measurement
domain and exclusive access for this session. Browsers do not supply such
a meter by default. Keep the latency policy when a meter is unavailable.

```js
import { loadAdaptiveCompute } from "./out/pair.compute.auto.mjs";

export async function measureQueries(instrument, queries, record) {
  const map = await loadAdaptiveCompute("times", {
    objective: "energy",
    workers: 3,
    energyMeter: {
      calibrationId: instrument.calibrationId,
      domain: instrument.domain,
      resolutionJ: instrument.resolutionJ,
      readJoules: () => instrument.cumulativeJoules(),
    },
  });
  try {
    for (const { a, b } of queries) {
      const output = await map.run(a.length, a, b);
      await record(output, map.lastDecision);
    }
  } finally {
    await map.close();
  }
}
```

- Supply nonempty `calibrationId` and `domain` strings and a finite,
  positive `resolutionJ`. The runtime checks the interface and stable
  metadata. The operator must verify calibration and match the measurement
  boundary to the question. For example, a GPU-only counter misses CPU
  work. Prefer a common whole-system boundary when comparing processors.
- Each completed call reads the meter after input and budget checks,
  before selection, then after synchronized completion. The interval
  includes setup, recovery copies, transfers and output assembly. Load
  time and validation of the returned result are separate. The readings
  must be finite, nonnegative and monotonic across calls. A backwards
  counter, changed calibration, sensor error or delta below resolution
  rejects the call with no decision. Use a new loader after replacing
  the meter or resetting the counter.
- The same eligibility and byte limits still apply. For each exact count,
  step count, scalar tile size and eligible set, each path gets one
  warmup and three interleaved samples from actual calls. Selection uses
  the median of the latest five warm samples, or the latest three until
  five are available. Within one resolution unit of the minimum, keep
  the incumbent or prefer the earliest eligible path. After each 32 calls
  probe another eligible path for drift. Cache at most 128 shapes per
  loader. Device or worker reset clears history.
- `lastDecision.energy` is null outside energy mode. In energy mode it
  includes calibration metadata, raw `startJ` and `endJ`, the gross
  `observedJ` and whether it entered the warm history (`sampled`).
  `predictedJ` holds each eligible backend's prior median or null for
  missing evidence. Recovery involving a failed probe or lost backend
  preserves the raw interval and returns null for attributed energy
  and predictions. Cancelled calls publish no decision.

The [worker](../../../crates/slime-cli/tests/web_workers.mjs),
[SIMD](../../../crates/slime-cli/tests/web_simd.mjs) and
[browser](../../../crates/slime-cli/tests/web_compute.mjs) controls use
**simulated counters**. They test selection, outliers and failure handling.
They provide no electrical measurements. For a comparison, retain raw
readings, elapsed time, idle controls and independently checked useful
work in long matched-throughput trials. Report any idle adjustment
separately from gross joules. Follow the
[measurement rules](../../../docs/v0.0.8-roadmap.md#measurement-discipline).

## Reproduce

Run from the repository root with LLVM 23, Node and Chrome with actual WebGPU support. Without `SLIME_TEST_CHROME`, the tests run only the Node and Wasm checks.

```fish
env SLIME_TEST_CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" cargo test -p slime-cli --test web_compute -- --nocapture
```

The [integration test](../../../crates/slime-cli/tests/web_compute.mjs) checks the emitted modules. Node verifies each cap one byte below the request without any adapter acquisition. Chrome intercepts real buffer creation and queue writes on a mixed-input, 65-step kernel at its exact ceilings. Expected totals are 1,332 bytes in GPU buffers and 1,328 bytes uploaded. The same test checks retained capacity, reset, a 262,145-element padded record spanning two chunks, device loss and a replacement device. A local Apple WebGPU run passed these controls. This is functional evidence only. It does not establish a speedup.

## Force SIMD for simple binary maps

Use explicit `--simd128` together with `--emit-compute` on a web library. Automatic target tuning alone does not add the extra exports. Call `loadSimdCompute` from the **regular** compute module. The forced path never probes WebGPU or chooses a scalar-only implementation.

```slime
@cpu_gpu
fn times(x: f32, y: f32) -> f32 { x * y }
```

```fish
slime build pair.slime --lib --target web --release --emit-compute --simd128 --out out
```

```js
import { loadSimdCompute } from "./out/pair.compute.mjs";
const kernel = await loadSimdCompute("times");
try {
  const a = Float32Array.of(1, 2, 3, 4, 5);
  const b = Float32Array.of(3, 3, 3, 3, 3);
  const bytes = await kernel.run(5, a, b);
  console.log(new Float32Array(bytes.buffer)); // 3, 6, 9, 12, 15
} finally {
  kernel.destroy();
}
```

The supported form is one strict f32 addition, subtraction, multiplication or division with two storage parameters in declaration order. The compiler checks the returned MIR value, including copies. Uniforms, records, other element types, fast math, compound expressions and branches are outside this subset. Unsupported kernels fail at load time. Counts below four fail before execution. Each Wasm chunk runs groups of four through unaligned 128-bit loads, arithmetic and stores, with zero to three remaining elements handled by the original batch function. Use a host with Wasm SIMD enabled. Compile a separate ordinary library for incompatible hosts.

The [SIMD test](../../../crates/slime-cli/tests/web_simd.mjs) compares three-step results with a separate `--no-simd128` build on byte-offset views, checks output guard bytes and crosses the Wasm chunk boundary. It changes each emitted four-lane opcode in a disposable module and requires exactly the four vector results to change for a seven-element input. This distinguishes an exported but unused vector path from execution. It measures correctness, not relative speed.

## Measure SIMD alongside CPU and WebGPU

With the same explicit SIMD build, enable vector selection in the adaptive module. It stays off by default.

```js
import { loadAdaptiveCompute } from "./out/pair.compute.auto.mjs";
const kernel = await loadAdaptiveCompute("times", {
  simd: true,
  minSimdCount: 64,
  minGpuCount: 4096,
});
try {
  const a = new Float32Array(100003).fill(3);
  const b = new Float32Array(100003).fill(2);
  for (let i = 0; i < 4; i++) {
    await kernel.runSteps(a.length, 2, a, b);
    console.log(kernel.lastDecision);
  }
} finally {
  kernel.destroy();
}
```

With all three paths eligible, successive calls in a fresh size and step bucket measure the ordinary CPU adapter, explicit four-lane SIMD and WebGPU. The fourth call uses the shortest measured time. Later calls use a 10% switching margin and rotate drift probes among challengers every 32 observations. The numeric policy and output layout are unchanged. These samples are real calls, with one output per call. Coarse browser clocks can produce ties, which retain the incumbent or favor the first eligible path during initial selection.

Read `eligible`, `simdRejected` and `gpuRejected` for constraints and `cpuMs`, `simdMs`, `gpuMs` for prior measurements. GPU transfer limits and adapter absence leave SIMD available. The default `minSimdCount` is four. Shorter inputs and unsupported kernels keep the ordinary paths. A build without explicit SIMD reports the missing build option. A mismatched Wasm artifact fails instead of silently changing backends.

For supported kernels this loads one compiled Wasm module into two private instances, each with its own linear memory. Load time and that memory cost are separate from steady dispatch timings and GPU limits. CPU means the ordinary compiler adapter, which may itself be optimized. Selection does not imply an independent speedup. A browser without Wasm SIMD support still needs a non-SIMD build.

## Force a native SIMD map

On ARM64 and x86-64, native libraries can vectorize straight-line expressions
on two `f32` storage inputs. Save these kernels as `pair.slime`.

```slime
@cpu_gpu fn times(x:f32, y:f32) -> f32 { x*y }
@cpu_gpu fn blend(x:f32, y:f32) -> f32 {
    let delta = y-x
    x + delta*0.25f32
}
```

Build both entry points for each kernel with one command.

```fish
slime build pair.slime --lib --target native --release --emit-compute --simd128 --out out
```

The generated `out/pair.h` declares scalar and SIMD C11/C++17 entry points. Link a
consumer against `out/libpair.a`. The C cartridge target also accepts
both switches. No web loader, device or runtime selection is involved.

```c
#include "pair.h"

int main(void) {
    const float a[] = {1, 2, 3, 4, 5};
    const float b[] = {3, 3, 3, 3, 3};
    float out[5];
    uint32_t groups = slime_map_times_simd(5, a, b, out);
    if (groups != 1 || out[0] != 3 || out[4] != 15) return 1;
    if (slime_map_blend_scalar(2, a, b, out) != 2) return 1;
    return out[0] != 1.5f || out[1] != 2.25f;
}
```

Each native kernel must return an expression that uses both inputs.
Copies, finite `f32` literals and `+`, `-`, `*`, `/` are supported.
The compiler follows local assignments in order, including repeated use of
the same intermediate. It preserves operand order and intermediate rounding.
It rejects branches, calls, uniforms, fast math and unsupported layouts.
The Web SIMD subset above and ordinary native builds are unchanged.

Pass three arrays of at least `count` floats. The two read-only inputs may
alias. The output must be disjoint from both. Pointers need float alignment
only. Counts above `INT32_MAX`, null or misaligned pointers and output
overlap return zero before any write. The caller remains responsible for
capacity and pointer validity.

* `_simd` requires at least four elements. It returns `count / 4` groups
  after processing any final one to three elements with the scalar helper.
* `_scalar` forces the scalar loop and returns the number of elements.
  Use it for short inputs or a scalar reference. Both entry points return
  zero without writes for counts below their minimum. A rejected SIMD
  call does not dispatch another path.
* `_auto` opts in to native lane selection. It calls the scalar entry
  for one to three elements and SIMD for four or more. It returns the
  element count on success, including the tail. Zero means no writes.
  The same alignment, length and overlap rules apply. It never retries
  a rejected call. This threshold is the width of one SIMD group.
  It makes no claim about the fastest path on a particular CPU.

Run the [native integration test](../../../crates/slime-cli/tests/native_simd.rs)
with LLVM 23 tools (Clang, Clang++, llc, llvm-objdump, llvm-nm and llvm-lib or llvm-ar) on the path.

```fish
cargo test -p slime-cli --test native_simd -- --nocapture
```

It disassembles the generated object and links a [C driver](../../../crates/slime-cli/tests/native_simd.c)
against the actual archive. It compares seven maps with independent C
arithmetic, including a multiply-add that changes under contraction, signed
zero and a subnormal input. A second build swaps every vector operation
in disposable LLVM IR. Only complete groups in the SIMD entry point should
change. A separate C++ consumer covers an internal kernel. The macOS ARM64
run verified counts through 1,000,000. Independent x86-64 execution of
the compound maps remains outstanding.
This test measures correctness only.

### Compare native scalar and SIMD on one CPU

Run the [paired benchmark](native_pair.py) from the repository root with
Python 3.10+, a Slime CLI built from this revision, Clang and llvm-objdump
on macOS or Linux. Choose a new output directory for each run. Pass
`--check-only` to build, inspect instructions and exercise the correctness
controls without collecting timings.

```fish
python3 bench/v008/compute/native_pair.py --slime target/debug/slime --out target/native-pair-01
```

The [kernel](blend.slime) blends two intensity arrays by one quarter.
The [C driver](native_pair.c) computes the independent reference as
`(3*x+y)/262144` from deterministic 16-bit integer samples. All intermediate
values are exactly representable. It checks input values, every output bit,
return counts and guard values on warmup and after each timed batch.
The runner requires matching checksums within each pair and across blocks.
Checksums are fingerprints for comparing samples. The full element checks
decide correctness. A control corrupts a vector result, a scalar tail value
and the output after a rejected call. Each must fail validation. The runner
also checks the linked executable for separate scalar and four-lane
subtract, multiply and add instructions.

Each of 30 fresh processes runs a shuffled size matrix. Each size starts
with scalar in 15 blocks and SIMD in 15. Both use the same resident inputs
and output address. Counts 0, 1 and 3 record SIMD refusal without a timing
ratio. Counts 4, 5, 37, 63–65, 255–257, 4,096, 100,003 and 1,000,000 cover
complete groups and tails. After a warm call, the timer includes
`ceil(262144/count)` synchronous checked C ABI calls and their return-count
checks. Allocation, setup, output validation, hashing and I/O are excluded.

Inspect `report.json` for the CPU, OS, load averages, compiler versions,
build commands, SHA-256 digests and chronological samples. Each timing
summary reports median, nearest-rank p95, sample variance and standard
deviation of **batch average nanoseconds per call**. The paired effect is
the median of scalar time divided by SIMD time. Values above 1 favor SIMD.
The 95% percentile interval resamples the 30 paired blocks 5,000 times.
Keep all raw block files, including slow observations. This diagnostic
measures one warm kernel. It cannot establish cold latency, energy use,
general speedup, or performance on another processor.

### Check Linux and Windows x86-64 output

Use the Windows cartridge to build a C header, COFF object and static
library from the same Slime kernel. The default CPU is generic x86-64.
Select `--target-cpu x86-64-v3` only when every target supports that tier.
The cross-build rejects `native` and `apple-m1` for these maps.

```fish
slime build pair.slime --lib --target windows-x86_64-msvc --release --emit-compute --simd128 --emit-llvm --out win
llvm-objdump -d win/pair.obj
```

The second native integration test compiles the map IR directly for Linux
ELF and Windows COFF with `llc`, without passing CPU flags again. For each
export it requires the corresponding packed XMM operation, such as
`mulps` for generic x86-64 and `vmulps` for x86-64-v3. It also compiles
a Windows C caller and checks the library's public symbols. This verifies
code generation. To exercise the Linux ABI, run the same test command
above on Linux x86-64. The Windows cross-build does not run a Windows app.

## Force a web worker pool

Every web library built with `--emit-compute` includes a separate worker
loader, a module worker and TypeScript declarations. Host these beside
the ordinary compute loader and Wasm module. The default adaptive policy starts no
threads. A forced call or explicit adaptive opt-in enables the pool.

```js
import { loadWorkerCompute } from "./out/pair.compute.workers.mjs";

const pool = await loadWorkerCompute("times", {
  workers: 3,
  maxTransferBytes: 2 * 1024 * 1024,
  timeoutMs: 30000,
});
try {
  const a = new Float32Array(100003).fill(2);
  const b = new Float32Array(100003).fill(3);
  const result = await pool.runSteps(a.length, 2, a, b);
  console.log(new Float32Array(result.buffer)[0], pool.lastRun); // 18
} finally {
  await pool.destroy();
}
```

Use module workers in a browser or Node 24+. Pass `wasm` bytes or a
compiled module when working from local files in Node. The loader
requires standalone Wasm without imports. Each of 2–16 workers (default
2) has its own instance. Each run must have at least one element per
worker. Overlapping calls and shared input buffers are rejected. The
loader snapshots the active input spans before yielding to the caller.
Uniforms include one value per step and are copied to each worker.
Typed input arrays remain usable after the call.

The default 64 MiB transfer limit counts all input and output payloads
per call, including duplicate uniform copies. It excludes initialization,
message headers, instance memory and final assembly. `lastRun` reports
payload totals, synchronized time, contiguous partitions and Node thread
IDs. A worker error, timeout or cancellation discards outstanding work
and closes the pool. The timeout applies independently to initialization
and each worker request. No scalar retry occurs.

The [Node check](../../../crates/slime-cli/tests/web_workers.mjs) compares
three-step results with a separate scalar instance, tests the exact
byte limit and one byte below it, verifies three distinct reused threads,
cancels work and forces one thread to exit. The Chrome integration checks
an uneven 2/2/3 partition. Run the web compute test in [Reproduce](#reproduce).
These checks verify distributed execution. OS scheduling and speedup vary.

## Select workers alongside scalar Wasm, SIMD and WebGPU

For repeated calls, opt into worker measurement in the adaptive loader.
Use a `--simd128` build for the SIMD path and a standalone module for
workers. The browser loads the two worker modules only if a call reaches
worker calibration. A Node caller must supply the Wasm bytes or module.

```js
import { loadAdaptiveCompute } from "./out/pair.compute.auto.mjs";

const map = await loadAdaptiveCompute("times", {
  simd: true, workers: 3, minWorkerCount: 4096,
  maxSnapshotBytes: 1 << 20, maxWorkerTransferBytes: 2 << 20,
  workerTimeoutMs: 30000,
});
try {
  const a = new Float32Array(100003).fill(3);
  const b = new Float32Array(100003).fill(2);
  for (let i = 0; i < 5; i++) {
    const bytes = await map.runSteps(a.length, 2, a, b);
    console.log(new Float32Array(bytes.buffer)[0], map.lastDecision);
  }
} finally {
  await map.close();
}
```

Each call runs one eligible implementation, starting with scalar, SIMD,
workers and GPU in order. A failed device or worker can trigger a retry.
After calibration the selector compares measured costs per count and
step bucket, keeps the incumbent within 10% and rotates drift probes.
First-use setup is reported separately. A short session may end before
a pool saves enough time to cover startup.

- `workers` defaults to zero. Set 2–16. The minimum is 4,096 elements by
  default and always at least one per worker. The transfer and timeout
  defaults match forced worker mode.
- `workerEstimate` prices the input partitions, duplicated uniform series,
  result payload and a separate recovery snapshot. A byte limit or shared
  input can exclude workers before startup. `workerRejected` includes
  runtime failures. `workerRun` records completed partitions only.
- `workersMs` predicts steady-state cost. `runMs` includes the snapshot,
  worker copies, message transfer, synchronized execution and assembly.
  A transport failure discards partial results and retries the snapshot
  on scalar Wasm. The failed attempt and retry stay out of calibration.
  Worker kernel exceptions propagate to the caller. After transport loss
  use `await map.resetWorkers()` to permit a fresh probe.
- During a call, `map.cancel()` requests cancellation. Await the pending
  promise, which rejects with `AbortError` without publishing a result or
  decision. Active workers terminate. Submitted GPU work may finish and
  retained buffers still count toward the budget. Call `destroy()` when
  idle for synchronous disposal or `await map.close()` to join workers.

Chrome on Apple WebGPU exercised all four paths on the same map. A separate
[Node test](../../../crates/slime-cli/tests/web_workers.mjs) compares the
actual choice against measured costs on a 256-step map, kills a worker,
checks recovery after caller input mutation and verifies kernel errors,
cancellation and exact transfer limits. No hardware speedup is assumed.

## Device loss after the first tile returns

Run the [standalone check](recovery.mjs) from the repository root with
Node 24, a release compiler and Chrome on a hardware WebGPU adapter.

```fish
env SLIME="$PWD/target/release/slime" SLIME_TEST_CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" node bench/v008/compute/recovery.mjs
```

Each run builds [a padded particle map](recovery.slime) and writes a
`report.json` beside the generated files under `target/compute-recovery-*`.
The report includes the compiler and Wasm SHA-256 digests. Missing hardware
or a fallback adapter fails the check.

The [browser check](check.mjs) runs 262,151 particles through 65 steps.
Seven records spill into the second tile. The last step in each tile
needs a second submission. The check corrupts the first 8 MiB mapped
readback before the loader copies it, changes the caller's particle and
uniform views, then destroys the device after the third submission.
The CPU must reconstruct the entire result from the snapshot. A separate
JavaScript calculation checks all 8,388,832 bytes, including padding.
Calibration uses different inputs to rule out a stale result.

On Chrome with Apple WebGPU, the `311c3d0` and `95785f6` compilers passed. Recovery
used 257 CPU tiles with a 65,536-byte Wasm scratch reservation. The runtime
reported unknown transfer totals on loss. Chrome received a fourth submit
call after destruction, but only the first readback completed. The report
counts queue requests separately from completed reads.

On a replacement device, cancelling at the same boundary returned
`AbortError` and published no result or decision. A fresh input on that
same device reused the buffers and matched every output byte. The observed
8,389,360 upload bytes and 8,388,832 readback bytes matched the exact
ceilings. This covers deliberate device destruction on one integrated GPU.
Physical unplug, driver failure and discrete GPU behavior remain unverified.
