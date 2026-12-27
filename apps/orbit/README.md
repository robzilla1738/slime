# Orbit

Drag through 100,003 stars or use the arrow keys to add a second source of gravity. Switch CPU and GPU at any time. Pause the motion and use **Compare** to run one step on both devices from the same state without advancing the scene. **Reset** restores the same seeded initial conditions. Reduced-motion users start paused.

## Build and check offline

From the repository root with LLVM and LLD on PATH, run these commands in fish.

```fish
cargo build --locked --release -p slime-cli
target/release/slime test apps/orbit/orbit.slime
node apps/orbit/build.mjs
open target/orbit/index.html
env SLIME_REQUIRE_GPU=1 node crates/slime-wasm/tests/verify_site.mjs target/orbit target/orbit-shots --orbit
```

Copy just `target/orbit/index.html` to run elsewhere. The build reports actual raw, gzip and Brotli sizes and rejects the complete file above 50,000 gzip bytes. No external fonts, network calls, build tools or server are needed to play it. Browser verification uses a disconnected Chrome tab. It exercises real WebGPU when available and a forced no-WebGPU case. Omit `SLIME_REQUIRE_GPU` on CPU-only machines.

## What runs where

The [Slime kernel](orbit.slime) updates position and velocity using a softened central force and symplectic Euler integration. It takes one 1/120-second step per rendered frame. There is no pairwise interaction or hidden reduction in particle count. Particle state occupies 1,600,048 bytes per buffer. The CPU uses two host arrays and bounded Wasm scratch. On WebGPU the two storage buffers double as vertex buffers. A separate staging buffer enables inspection. The renderer reads the new state in the same command submission. GPU steps render directly from storage. Switching to CPU or comparing results downloads the current state if it has changed. Long uninterrupted runs also take a bounded recovery checkpoint.

Slime generates the Wasm module, compute shader and binding layer. JavaScript owns input, startup, seeded initial conditions, timing and drawing. The display shader is handwritten WGSL with a WebGL 2 fallback. Both renderers display every star. A CPU-only simulation still needs a graphics context to display the scene.

The frame timer averages work over approximately half a second. It includes queue completion on WebGPU and submission only on WebGL. The comparison uses the maximum absolute difference over all 400,012 components, with a limit of 0.000002. A comparison checks a single transition. Floating-point trajectories can diverge over time. The simulation is for visual exploration.

## Device loss and recovery

Orbit keeps the last state shared with the host and the intervening gravity inputs. Each GPU step records four 32-bit values before dispatch, including the time step. No GPU readback is needed for the first 4,096 steps. Before accepting another step with a full 64 KiB log, Orbit downloads a single 1,600,048-byte checkpoint into the existing host array. At 60 frames per second that happens about every 68 seconds of uninterrupted GPU play, averaging 391 bytes per step. A successful CPU handoff, comparison download or reset starts a fresh log. A failed download leaves the previous checkpoint intact.

After device loss, Orbit requests a replacement device, rebuilds the render and compute pipelines, uploads the checkpoint and replays the recorded inputs in order. Replay uses `runStepsGPU` to group up to 64 ordinary dispatches into a pass. Each dispatch has its own four controls and writes back to a storage buffer before the next step. A full log requires 64 queue submissions and no readback. Only the final state is displayed. The simulation keeps its running or paused setting. If a replacement is unavailable or fails during restoration, the same Slime kernel replays on Wasm and WebGL 2 draws the result. Select **GPU** to retry. Long CPU replays show progress. Orbit passes up to 32 recorded controls to `runStepsInto` at once. All 32 steps execute inside Wasm scratch space with one upload and download per chunk. The app yields to the browser after every full batch through `scheduler.yield()`, with an animation frame fallback. The fallback requires a working WebGL 2 context. Neither an operating system graphics reset that disables both APIs nor a page crash is recoverable by this mechanism.

The default Chrome check uses real `GPUDevice.destroy()` calls during play, while paused, during a mapped transfer, during replacement pipeline setup and after submitting the first batch of a 129-step recovery. The last case checks every component after CPU recovery against a separate binary32 calculation and checks the subsequent upload to a fresh GPU device. It compares all 400,012 components before and after same-adapter recovery, forces adapter unavailability for a one-step CPU replay and verifies the GPU rejoins from the CPU state. The instrumentation lives in `loss.mjs` and is excluded from the shipped HTML.

For the full log check, run this additional command in fish.

```fish
env SLIME_REQUIRE_GPU=1 SLIME_ORBIT_SOAK=1 node crates/slime-wasm/tests/verify_site.mjs target/orbit target/orbit-shots --orbit
```

This pass requires a physical WebGPU adapter and prints its identity. It renders 8,192 steps at normal browser cadence, checks for zero application readbacks in the first 4,096 and one checkpoint across both windows, then destroys the device with a full log. Same-adapter replay must reproduce all 400,012 binary32 components exactly, including signed zeros. The fallback must match an independent binary32 model after 4,096 steps on the CPU. On rejoin, the uploaded checkpoint must match exactly, and the next GPU dispatch must agree with the independent model within the existing single-step tolerance of 0.000002. The endpoint report includes the measured CPU–GPU difference after all 4,096 replay steps.

With the pointer force disabled, the test measures each particle's specific energy and signed angular momentum at the two checkpoints bounding the second 4,096-step window. It requires finite state and bounds the maximum relative drift across all particles to 5% for energy and 0.1% for angular momentum on both the original GPU trajectory and the recovered CPU trajectory. The energy bound allows for the finite integration step. Energy uses the softened central potential with its zero at the origin. Reversing one particle's velocity provides a control that preserves its energy and changes its angular momentum.

The map timer covers the mapping wait. Recovery timers run from destruction to binding the restored vertex buffer or uploading the WebGL data. They include browser scheduling and exclude final presentation.


## Measuring CPU replay

Keep the previous Orbit build in `target/orbit-before`, then build the new one in `target/orbit` and run the following command.

```fish
node bench/v06/compute-sequence.mjs target/orbit-before target/orbit
```

The [benchmark](../../bench/v06/compute-sequence.mjs) requires byte-identical Wasm and WGSL across builds. It checks every output byte against 32 calls through the older loader, checks that inputs remain unchanged and times only execution. Each of 60 measured blocks runs all three modes. A seeded shuffle balances all six orders after six warmup blocks. The intervals resample paired block ratios 10,000 times. The [results](../../bench/v06/showcase/apple-orbit-sequence.json) cover one synthetic input on one host. Browser recovery also includes device acquisition, drawing setup and yields.

## Measuring resident GPU replay

Run this from the repository root after building Orbit. The final argument is the Chrome executable.

```fish
node bench/v06/orbit-replay.mjs bench/v06/showcase/orbit-before-batching.html.gz target/orbit "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
```

The [runner](../../bench/v06/orbit-replay.mjs) checks the archived page digest and loads each page's simulation and renderer code without starting its animation loop. Both use one GPU device and start from their own seeded checkpoint. The controls change every step. The timed interval covers uploading the checkpoint and controls, creating transient resources, submitting work, waiting for the queue and releasing the temporary buffers. It excludes device acquisition, rendering and the final readback used for verification.

For nine lengths from 1 to 4,096, the runner counts API calls, checks that temporary buffers are destroyed and compares every final component by its binary representation. It then removes instrumentation and times 30 full pairs, evenly split between execution orders and shuffled with a fixed seed. Every pair must agree on all 400,012 components. The [first run](../../bench/v06/showcase/apple-orbit-gpu-pairs.json) and [repeat](../../bench/v06/showcase/apple-orbit-gpu-repeat.json) include the complete timing series. The [device-loss run](../../bench/v06/showcase/apple-orbit-gpu.log.txt) measures the broader recovery path.
