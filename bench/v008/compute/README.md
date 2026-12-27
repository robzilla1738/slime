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

Use a pure kernel whose numerical contract permits both backends. The first eligible call measures Wasm. The second tries WebGPU, subject to device support and all four byte limits. Later calls use measured cost and periodic drift probes. Each call returns one result. Zero is a valid ceiling. Negative, fractional and unsafe limits fail at load time.

| Option | What the limit covers |
| --- | --- |
| `maxSnapshotBytes` | Host-side recovery copy of active input spans, including each uniform's full step series once |
| `maxUploadBytes` | All queue writes across the call, including the count and repeated per-step uniform writes for each chunk |
| `maxGpuBufferBytes` | Requested sizes of the retained WebGPU buffers, including inputs, output, count, readback and up to 64 sets of step uniforms |
| `maxReadbackBytes` | Total output bytes mapped for the host across all chunks |

The ceilings constrain eligibility for WebGPU. They do not cap Wasm, process RSS, browser-internal allocations, device padding or pipeline memory. The loader reuses larger buffers for smaller calls. Additional uniform buffers can push a retained pool over budget even when a fresh pool would fit. In that case the operation uses Wasm without increasing the pool. Call `resetDevice` between operations to release the old pool and clear timing history.

Inspect `lastDecision.gpuEstimate` for the proposed snapshot, uploads, readback, buffer bytes, chunk count and rejection reason. Before a device is known, estimates assume only the loader's 16 MiB storage chunk limit. The sidecar recalculates with device limits before submitting GPU work. Actual completed transfers appear as `uploadBytes` and `readbackBytes`. Interrupted GPU transfers are unknown and reported as null. A loss recovery uses the active input snapshot.

`elapsedMs` covers the whole call. `setupMs` isolates first GPU acquisition and compilation. `runMs` includes `snapshotMs` plus `synchronizedMs` on both cold and warm samples. The synchronized interval is host time through completion, including any Wasm retry. These are not hardware shader timestamps.

## Reproduce

Run from the repository root with LLVM 23, Node and Chrome with actual WebGPU support. Without `SLIME_TEST_CHROME`, the tests run only the Node and Wasm checks.

```fish
env SLIME_TEST_CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" cargo test -p slime-cli --test web_compute -- --nocapture
```

The [integration test](../../../crates/slime-cli/tests/web_compute.mjs) checks the emitted modules. Node verifies each cap one byte below the request without any adapter acquisition. Chrome intercepts real buffer creation and queue writes on a mixed-input, 65-step kernel at its exact ceilings. Expected totals are 1,332 bytes in GPU buffers and 1,328 bytes uploaded. The same test checks retained capacity, reset, a 262,145-element padded record spanning two chunks, device loss and a replacement device. A local Apple WebGPU run passed these controls. This is functional evidence only. It does not establish a speedup.
