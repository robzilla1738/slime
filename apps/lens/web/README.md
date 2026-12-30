# Lens for offline Chrome

**[Try it at slimelang.org](https://slimelang.org/demos/lens/)**

Open the generated `target/lens-web/lens.html` directly from disk. Drop a UTF-8 JSON Lines file or try the sample. Filter with the severity and component menus, then click a histogram bar to select its time range. Click again to clear the time range. Tab to the records, use the arrow keys, Home, End or Page Up/Down, press Enter for the original JSON or C to copy it. Export writes the original matched bytes with one LF per record.

From the repository root, with the Slime CLI toolchain and Node installed, run

```sh
cargo build -p slime-cli
npm ci --prefix apps/lens/web
node apps/lens/web/build.mjs
node apps/lens/web/test.mjs --browser
```

The browser check requires Chrome and a WebGPU device. Omitting `--browser` checks the generated bindings and independent oracle in Node. Set `LENS_CLI` to a compiled native client to compare the same four exports. The toolchain is needed only at build time. The HTML includes the Slime parser, generated bindings, worker, chart shader and sample. Its content security policy disables network access. The stylesheet and native buttons provide keyboard focus and a CPU rendering path on machines without WebGPU.

The worker reads 1 MiB chunks. It keeps 31 bytes per indexed record in blocks of 16,384 entries and reads message bytes on demand. Export creates a local Blob proportional to the selection size. The first 100 invalid lines have explicit diagnostics. Component suggestions currently cover the first 1,024 distinct IDs. Component identity follows the [version 1 contract](../../../packages/lens_core/CONTRACT.md), including 32-bit hash equality. Timestamps and selections retain integer precision. Display time uses UTC where JavaScript dates can represent the value.

The offline browser and native CLI tests passed on macOS using the sample, including a forced WebAssembly memory growth before each query. The browser test compared WebGPU and CSS paths. It measured 672 bytes of vertex data for 21 buckets per chart update. The larger Node case crossed a column block boundary and recovered after an oversized line.

Run `node apps/lens/web/check-types.mjs` after the build for an independent TypeScript ES module consumer. It uses strict NodeNext resolution, compiles against the generated `.d.mts` declaration and executes the result with the actual WebAssembly module. The sample checks an error event, a filtered debug event and a malformed input. For the CLI and X11 application see the [native guide](../../../docs/v0.3-lens-native.md).
