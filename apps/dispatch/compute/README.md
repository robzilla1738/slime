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

## Interface

`createDispatch()` returns a private scheduler. Call `prepare(points)` to pack a validated snapshot, then `await search(snapshot, {x,y,radius}, mode)` on that instance. Replace the snapshot after any point change. Passing a raw array validates and packs on every call. Points have unique unsigned integer IDs, coordinates from 0 to 32767, unsigned capacity and an optional boolean closed flag. Version belongs to the durable reservation protocol. Radius is an integer from 0 to 65535.

The forced modes `cpu`, `workers` and `gpu` propagate failures. Automatic mode measures each eligible path on real queries, distinguishes uploaded from resident work, and retains an in-memory history per batch size. It uses the CPU for small batches. The reported elapsed time includes waiting, initialization and any fallback. The separate compute time excludes queue delay and setup. Test `loseDevice()` with a real active GPU. A failed forced search rejects. An automatic search can recover on the CPU with its original snapshot. Always call `await destroy()` on completion.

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

The last prepared snapshot stays resident. A changed snapshot transfers 20 bytes per point plus a 16-byte query per worker. Repeated queries transfer only that query per worker. Each returns an 8-byte result. These payload counts exclude worker startup, code loading and protocol framing. GPU transfer counters remain zero. Worker compute time includes startup on a cold pool. The selector does not choose or train on workers. The two-backend benchmark is not a claim about the fastest available parallel implementation.

Use `node apps/dispatch/compute/verify.mjs --web-workers` to check Node and Chrome, including the embedded data-URL module used by the offline bundle. The GPU command also runs these checks.

## What the reports cover

The raw benchmark measures prepared snapshots, including the winning rank readback. It records preparation and first-use costs separately, warms 16 searches, then runs the manifest sample count over 16 deterministic queries. The checker independently calculates expected winners and checks the manifest, input and exact bundled module hashes. Keep the full output directory, including the unmodified sample sequence.

The selector comparison uses three independent instances. Forced results never train automatic decisions. The resident case repeats a single snapshot. Streaming alternates two distinct point buffers. Query order is paired by block with randomized backend order. Full mode omits `--smoke` and runs 30 blocks per cell after eight warmups. A separate scalar oracle checks every result, including warmups. Report cells below the 0.025 ms timing floor individually and exclude them from the slowdown ratio gate. A smoke result cannot establish a performance win. These are Dispatch-specific CPU/Wasm and GPU trials. They do not establish native SIMD, multicore, device-energy or cross-hardware results.

Run `node apps/dispatch/compute/compare.mjs target/with-workers.json --workers` for an additional comparison. The four isolated instances exercise scalar, worker pool, GPU and automatic modes. All four execute every shuffled block. Both comparisons isolate each input size in a fresh browser to release previous Wasm instances and carry the random sequence across sizes. The baseline is the lowest of all three forced medians, recomputed within each paired bootstrap sample. Worker transfer checks include per-shard uniforms, changed input snapshots and the two-word local winners. Compare startup and warm results separately. A missed threshold exits nonzero and retains the measurements.
