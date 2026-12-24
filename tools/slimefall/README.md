# Slimefall regression tests

The original source and interop cases come from Slimefall commit `7994953` and the shader and page probes from `8f96b38`. The original baseline records the results against Slime `211376f`. Additional cases test guarded alternatives, bindings and nested NaNs.

Build the CLI with `cargo build -p slime-cli` and run `node tools/slimefall/run.mjs`. A positional filter such as `01_` selects cases. The runner compares VM assertions and release WebAssembly against hand-written results, compiles C clients with generated headers, validates shader output and runs both Canvas 2D pages. Package builds take place in a temporary directory.

For GPU execution set `WEBGPU` to the absolute path to `webgpu/index.js` from the npm package `webgpu@0.6.2`, or install that package where Node can resolve it and pass `--gpu`. This mode requires a working Dawn adapter. GPU results come from buffer and texture readbacks. A missing adapter fails the run. Without a GPU request, the report distinguishes compilation from execution.

A wrong result, a failure after a successful check, a missing required case or rejection of an entry in `passing.txt` fails CI. Extend that list when a previously rejected feature starts working. The undeclared-module case must stay rejected.

On macOS, run `node tools/slimefall/test_metal.mjs` to dispatch the compute fixtures with Metal and verify offscreen Lens and Asteroids draws. See [Metal verification](../../docs/v0.3-metal.md) for prerequisites and readback results.
