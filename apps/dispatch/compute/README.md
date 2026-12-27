# Dispatch scoring and measurement

The [shared Slime package](../../../packages/dispatch_score/src/lib.slime) maps points to integer ranks and compares pairs. Both WebAssembly and WebGPU use those same functions. The GPU scheduler groups 128 ranks at a time, pads the last workgroup by repeating its last valid rank, then reduces group winners until a single 8-byte answer remains. The CPU schedule pairs halves and carries an odd tail unchanged. Both handle an empty input explicitly. The distance sentinel is larger than any valid squared distance, leaving every unsigned 32-bit ID available.

## Run from the repository root

```sh
apps/dispatch/compute/build.sh
node apps/dispatch/compute/verify.mjs --gpu
python3 -B apps/dispatch/compute/measure.py dispatch_cpu target/dispatch-cpu-run
python3 -B apps/dispatch/compute/measure.py dispatch_apple target/dispatch-apple-run
node apps/dispatch/compute/compare.mjs target/selection-smoke.json --smoke
```

Use Node 22+, Python 3.11+ and a built Slime compiler. Set `SLIME_BIN` for a path other than `target/release/slime`. Set `SLIME_TEST_CHROME` outside the default macOS Chrome installation. Omit `--gpu` for CPU-only checks. Each measurement needs a new destination. The Apple profile requires an Apple M5 Max and Chrome WebGPU. Discrete hardware qualification is separate.

## One answer or repeated queries

For one answer, use `searchOnce`. It starts the scalar Wasm compiler while validating and copying the input. It never requests a GPU device, starts workers or runs calibration queries. Concurrent calls have separate Wasm memories. Only the compiled module is cached. Empty input skips compilation. A bounded CPU rank budget works here too.

```js
import { searchOnce } from "./index.mjs";

const points = [{ id: 7, x: 9, y: 10, capacity: 1 }];
const answer = await searchOnce(points, { x: 10, y: 10, radius: 1 });
console.log(answer.id, answer.elapsedMs);
```

The automatic scheduler also starts with a scalar query. On later calls it may pay accelerator initialization costs. For a short burst over a fixed map, prepare once and choose `"cpu"`. For sustained work, compare the fully synchronized paths on your own host. See the [measured first-use and payback table](first-use.md).

## Interface

`createDispatch()` returns a private scheduler. Call `prepare(points)` to pack a validated snapshot, then `await search(snapshot, {x,y,radius}, mode)` on that instance. Replace the snapshot after any point change. Passing a raw array validates and packs on every call. Points have unique unsigned integer IDs, coordinates from 0 to 32767, unsigned capacity and an optional boolean closed flag. Version belongs to the durable reservation protocol. Radius is an integer from 0 to 65535.

The forced modes `cpu`, `workers` and `gpu` propagate failures. Automatic mode measures each eligible path on real queries, distinguishes uploaded from resident work, and retains an in-memory history per batch size. It uses the CPU for small batches. The reported elapsed time includes waiting, initialization and any fallback. The separate compute time excludes queue delay, GPU device creation and GPU buffer setup. Worker launch remains included in the first worker call. Test `loseDevice()` with a real active GPU. A failed forced search rejects. An automatic search can recover on the CPU with its original snapshot. Always call `await destroy()` on completion.

## Parallel CPU execution

```js
const d = await createDispatch({ workers: 3 });
try {
  const snapshot = d.prepare(points);
  const result = await d.search(snapshot, {x: 10, y: 10, radius: 1}, "workers");
  console.log(result.id, result.workerCount, result.workerInputBytes, result.workerOutputBytes);
} finally {
  await d.destroy();
}
```

Set `createDispatch({ workers: 3, autoWorkers: true })` to include the pool in automatic decisions for batches of at least 4,096 points. Worker startup can dominate a one-off query, so the default leaves it out. Each residency and size bucket samples eligible paths on successive real searches, smooths completed times and requires a 10% improvement to switch. Worker startup is reported in the cold elapsed time. The predictor samples transfers separately for resident and changed snapshots, excluding the first pool launch. Each backend retains its own history when another device changes residency. The GPU setup is visible in elapsed time. Forced calls do not update predictions. Inspect `prediction.autoEligible`, `prediction.autoRejected` and `prediction.selected` alongside the actual backend. If worker launch fails during automatic calibration, the same snapshot runs on the CPU and the pool cools down for one second. The historical two-path comparison does not qualify this three-path option.

The pool starts on the first selected worker query. The limit defaults to four, accepts integers from 1 to 32 and is capped at the number of points for each query. Node uses worker threads. Browsers use module workers. Served applications need permission to load blob workers and the app module. The standalone page uses data URLs throughout the worker module graph so it also works directly from disk. Each worker calls the same generated Slime Wasm kernels as scalar CPU. Contiguous shards reduce to one rank each. The coordinator applies the Slime minimum reduction to these ranks in shard order.

The last prepared snapshot stays resident. A changed snapshot transfers 20 bytes per point plus a 16-byte query per worker. Repeated queries transfer only that query per worker. Each returns an 8-byte result. These payload counts exclude worker startup, code loading and protocol framing. GPU transfer counters remain zero. Worker compute time includes startup on a cold pool. The default selector leaves workers disabled. The two-backend benchmark is not a claim about the fastest available parallel implementation.

Use `node apps/dispatch/compute/verify.mjs --web-workers` to check Node and Chrome, including the embedded data-URL module used by the offline bundle. The GPU command also runs these checks.

## Cost refresh and memory limits

Each instance has its own cost table. Sizes use four logarithmic buckets per doubling, with separate GPU and worker arrival costs for new and resident data. A prepared handle is reusable by identity. Preparing another handle requests a new upload, even for equal values. Raw arrays are copied and validated on each call. Never change a map without passing updated points or a new prepared handle.

The first scalar execution can overstate warm cost. The selector confirms its provisional price on a later query. GPU buffer creation is timed independently as `gpuBufferSetupMs` when buffers are allocated. The full cost remains in `elapsedMs`. It exercises each eligible path before settling and never repeats a completed query just to calibrate it. A measurement that is 64 automatic queries old in that size bucket gets a refresh. Individual spikes contribute at most twice the previous estimate to the moving average. Three consecutive samples on a path exceeding 1.5 times its current estimate invalidate that bucket. These are local timing observations. No persistent device profile or calibrated energy measurement is implied.

```js
const constrained = await createDispatch({
  maxGpuBufferBytes: 0,
  maxWorkerPointBytes: 0,
  maxCpuRankBytes: 96 * 1024,
});
try {
  const result = await constrained.search(points, query);
  console.log(result.backend, result.prediction.autoRejected);
} finally {
  await constrained.destroy();
}
```

All three limits default to unrestricted logical sizes. Automatic mode excludes over-budget devices. Forcing one rejects before launch. `prediction.gpuBufferBytes` counts points, ranks, query, count, readback and every reduction level. `prediction.workerPointBytes` counts one partitioned copy of the point map. The CPU budget bounds the two reusable rank arrays per scoring lane. At 24 bytes, the minimum, each step can combine a previous winner and one new point. The same Slime kernel orders every tile. None of these counters includes driver overhead, JS runtime, Wasm linear memory, thread stacks, messages, coordinator reduction or the caller's snapshot. They do not bound process RSS.

Run `node apps/dispatch/compute/verify.mjs --gpu-resources` for the focused Chrome WebGPU audit. The full `--gpu` check includes it. The audit traces actual browser buffer calls on a non-fallback adapter and independently checks the answer for each search. A 100,003-point snapshot fits at exactly 2,806,432 live buffer bytes. At one byte below that limit it must use CPU in automatic mode and reject forced GPU before requesting a device. The audit also checks resident queries, same-size uploads, refusal with a live device, resize and release. Injecting a second result copy must fail the audit even though the winner and the scheduler's 8-byte readback report stay the same.

These observations cover logical live `GPUBuffer.size` values, explicit buffer transfers, mapped ranges and queue synchronization calls in Dispatch. Chrome does not expose physical VRAM residency, internal staging copies or driver memory through these calls. The audit runs outside the timing benchmarks.

Use a fresh path to write a versioned report, then verify it offline with Node.

```sh
node apps/dispatch/compute/verify.mjs --gpu-resources --resource-report target/dispatch-resources.json
node apps/dispatch/compute/resource-report.mjs target/dispatch-resources.json
node apps/dispatch/compute/resource-report.test.mjs target/dispatch-resources.json
```

`--gpu` also accepts `--resource-report PATH`. Keep the report with the captured source tree and exact `generated/kernel.mjs`, which embeds the WGSL and Wasm used in the run. The verifier needs those files and the fixture definition. It reads the report and local files without launching Chrome or using the network. It checks source and input SHA-256 digests, compares actual upload payload digests against regenerated packed inputs, and recomputes winners, transfers, peak live bytes and budget refusals from the ordered trace. The final command tests rejection of mutated evidence. The report records browser calls and their payloads at the JavaScript boundary. Its source and payload checks detect inconsistency with the fixture and checkout. They do not authenticate who ran Chrome.

## What the reports cover

The raw benchmark measures prepared snapshots, including the winning rank readback. It retains preparation, first-use cost and all 16 warmup searches, then runs the manifest sample count over 16 deterministic queries. The checker independently calculates expected winners and checks the manifest, input, driver, tracer and exact bundled module hashes. It checks the reported cold upload separately from resident query transfers. Keep the full output directory, including the unmodified sample sequence.

After timing, a fresh scheduler replays all 16 queries once with instrumentation. The `untimed_replay` section covers only that sweep. The independent [Python verifier](../../../bench/v008/verify/dispatch_resources.py) checks every operation against the current adapter layout. Missing evidence blocks success. An altered binding, additional copy or changed reduction layout requires investigation even when every result is correct and the existing readback ceiling is met.

- On CPU, the trace records JavaScript calls to `WebAssembly.Memory.grow` and typed-array `set`. It tracks the score and minimum adapters separately, including chunks, uniform copies, returned ranks and the odd tail at each reduction step. It excludes the initial Wasm memories, internal copies and other JS or engine allocations.
- On WebGPU, the trace records actual buffer requests and releases, upload hashes, copies, submission, mapping and raw winner bytes. The verifier checks the non-fallback adapter and reconstructs the packed point and query payloads. Peak bytes refer to requested buffer sizes. Physical device memory, driver-internal copies, electricity and process RSS remain outside this trace.

Repeat verification offline on the same checkout with the original full commit hash. The command below expects the CPU output directory created above. Use the historical verifier for older evidence. To compare the original `samples.json` and rebuild the entire measured module byte for byte, append `--compiler target/release/slime` with the same compiler used for capture. Smoke and full qualification require this extra check for the CPU profile. The profile verifies output and accounting only.

```sh
d=target/dispatch-cpu-run
python3 -B bench/v008/verify/report.py dispatch_cpu "$d/points.json" "$d/dispatch.mjs" "$d/evidence.json" --revision "$(git rev-parse HEAD)"
```

The selector comparison uses three independent instances. Forced results never train automatic decisions. The resident case repeats a single snapshot. Streaming alternates two distinct point buffers. Query order is paired by block with randomized backend order. Full mode omits `--smoke` and runs 30 blocks per cell after eight warmups. A separate scalar oracle checks every result, including warmups. Report cells below the 0.025 ms timing floor individually and exclude them from the slowdown ratio gate. A smoke result cannot establish a performance win. These are Dispatch-specific CPU/Wasm and GPU trials. They do not establish native SIMD, multicore, device-energy or cross-hardware results.

Run `node apps/dispatch/compute/compare.mjs target/with-workers.json --workers` for an additional comparison. The four isolated instances exercise scalar, worker pool, GPU and automatic modes. All four execute every shuffled block. Both comparisons isolate each input size in a fresh browser to release previous Wasm instances and carry the random sequence across sizes. The baseline is the lowest of all three forced medians, recomputed within each paired bootstrap sample. Worker transfer checks include per-shard uniforms, changed input snapshots and the two-word local winners. Compare startup and warm results separately. A missed threshold exits nonzero and retains the measurements.


Use `--seed=NUMBER` with a fresh unsigned 32-bit seed for independent queries and orderings. The report records the seed. Each cell's `cost` lists time spent in calibration queries and all eight warmup queries, plus the corresponding warmup for the fastest steady forced mode. `extraQueriesToRecover` estimates how many more calls at those warm medians would repay any excess warmup time. Zero means no premium remained at the end of warmup. Null means either no measured savings or a below-floor cell. It is a projection, not a guarantee.
