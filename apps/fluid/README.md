# Undertow

**[Try it at slimelang.org](https://slimelang.org/demos/undertow.html)**

Stir a periodic fluid with the pointer or focus the canvas and use the arrow keys. **Ink** follows a passive pigment, **Spin** shows signed vorticity and **Speed** shows velocity magnitude. **Step** advances four lattice ticks and pauses. Reduced-motion users start paused.

**Replay** starts a fixed 240-frame stroke. **Record** replaces that clip with the next 240 frames or until you stop. Each recorded frame stores the exact four float32 paddle inputs consumed by the solver. A recording also keeps its initial and final fields. Replay restores the initial state and reruns the calculation. On the same backend, “Exact replay” requires equality of every final 32-bit word. Switching backends preserves the field. Expect small floating-point differences across devices.

## Build and verify

Run from the repository root with LLVM, LLD and Node 24 on PATH. Chrome or Chromium is required for browser verification. No npm install is needed.

```fish
cargo build --locked --release -p slime-cli
target/release/slime test apps/fluid/fluid.slime
node apps/fluid/build.mjs
open target/fluid/index.html
env SLIME_REQUIRE_GPU=1 node apps/fluid/verify.mjs
```

Set `SLIME_BIN` to use another Slime executable. Set `CHROME` to select a browser. Omit `SLIME_REQUIRE_GPU` on CPU-only machines. The verifier always checks Wasm and reports the adapter that was available. Requiring a GPU rejects absent and software fallback adapters.

Copy **only** `target/fluid/index.html` to run the app offline. It includes Wasm, Slime-generated WGSL, the host and display code, controls and styles. The build rejects a complete download over 30,000 gzip bytes. The verifier writes `target/fluid/evidence.json` and screenshots. Its two offline page loads each require exactly one local file. The second disables WebGPU. No reference solver ships in the page.

## Physics and acceptance

[fluid.slime](fluid.slime) uses the same `site` function in the Wasm loop and the GPU compute shader. On a 256 × 160 torus, each tick pulls nine lattice Boltzmann populations from neighboring cells, computes density and momentum, applies a local paddle force and relaxes toward the D2Q9 equilibrium with BGK relaxation rate 1.88. The rest population retains the residual density to avoid systematic mass drift from rounded weights. The tenth float is a bilinearly advected tracer. The paddle injects ink. Only the nine fluid populations count toward mass. The model is intended for interactive low-Mach visualization.

[model.mjs](model.mjs) defines the deterministic initial field and paddle sequence. Four ticks per frame for 240 frames give 960 ticks, or 39,321,600 cell updates per reference run. The independent [float64 oracle](reference.mjs) pushes populations along discrete directions and computes all nine equilibrium values directly. It checks the CPU field after ticks 4, 240, 480 and 960. Both browser backends compare all 409,600 final components to the oracle. The limits are 0.0002 absolute population error, 0.002 absolute pigment error and 50 ppm peak absolute mass drift at frame boundaries. The verifier also records a real browser pointer drag, checks that it moved the ink relative to an unstirred run and requires byte-identical replay.

The browser also captures all three displayed fields from the compositor at 512 × 320 pixels. For each field it holds the state fixed while handing it from GPU to CPU. The maximum permitted difference per 8-bit channel is 4 and the mean must be below 0.01. A separate check compares the GPU mass audit with the full CPU sum after tick 960 to within 0.000001 ppm. The reference sequence must finish with no full-field downloads before verification.

## Resident rendering and recovery

The application starts on CPU. Selecting GPU creates a WebGPU device, uploads the current field and keeps the simulation buffers resident. Each frame contains four Slime dispatches, a measurement pass and a render pass in one submission. The host writes a 16-byte paddle and reads **12 bytes** containing two mass components and one validity flag. [display.wgsl](display.wgsl) accumulates fixed-point mass with integer atomics, with 15 fractional bits in the high component and another 17 in the low component. The GPU and Canvas renderers use the same palette, resolution and interpolation.

A full field is 1,638,400 bytes. Returning to CPU, capturing a snapshot or starting or finishing a recording can request that transfer. Same-backend playback also downloads the final state for the exact comparison. Pausing and changing field views require no download. A 57,600-byte paddle history supports device recovery. After 3,600 uninterrupted GPU frames the host takes a checkpoint and reuses the history. If the device fails, Wasm recomputes intervening steps from the last synchronized state. The application reports this transition because cross-backend rounding can change the trajectory.

## Measurement boundaries

The CPU uses two arrays in Wasm. The GPU adds two simulation buffers, a scalar display field, a palette, uniforms and small mass buffers. The steady total excludes the presentation surface and the temporary full-field staging buffer used for a snapshot. A completed recording retains 3,280,640 bytes for two field snapshots and the input tape.

`await window.undertow.snapshot()` returns a copy in row-major order. `window.undertow.report()` gives the selected backend, frame and state, mass drift in ppm, Wasm pages, GPU buffers, recording bytes and timing percentiles over the latest 240 frames. The hash is null while the field lives only on the GPU. Frame work includes simulation, synchronization, mass measurement and drawing. Frame interval measures successive starts. GPU stages use browser host timestamps, so a short stage can round to zero. Queue completion and mapping share one measurement. Startup is measured to the first rendered field and installed controls. The verifier samples JS heap usage separately through Chrome. Peak resident process memory, engine allocation rate, isolated device time and browser compositor memory remain unknown.

The page displays its own compressed size. The builder iterates until that label matches the final HTML measured by Slime's portable level-9 compressor (`slime size --asset`). It also measures host zlib independently. Both must pass the 30,000-byte limit. Host zlib versions can encode the same page at slightly different sizes.
