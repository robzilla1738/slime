# Typed texture readback

Run `direnv exec . tools/slimefall/resources/test.sh` with a current
`target/debug/slime` or set `SLIME` to another compiler. macOS runs
the generated Metal shader using the system Metal framework. Set
`WEBGPU` to the absolute path of the Node `webgpu` package's `index.js`
to also run the generated WGSL with Dawn. Linux runs the WebGPU path
when configured. Both consume the compiler's manifest and shader output
from `target/typed-resource-readback`.

The two source pixels have red values 64 and 192 and alpha 127 and 255.
Green comes from an exact load of the second texel in both fragments.
The blue channel compares the pixel centers at 0.25 and 0.75 against a
depth attachment cleared to 0.5. The expected RGBA bytes are
`[64, 224, 255, 127, 192, 224, 0, 255]`. Matching both pixels checks
the helper's texture and sampler arguments, explicit gradients, implicit
sampling, an integer texel fetch, and both comparison outcomes. The
bindings deliberately interleave two groups and use noncontiguous slots.

The native Metal and Dawn readbacks both matched on Apple M5 Max during
the v0.3 development run. This probe exercises offscreen rendering.

## WebGL2

With Playwright installed for Node and Chrome available, run these commands
from the repository root. To use Chromium, set `SLIME_TEST_CHROME` to its
executable path. Set `NODE_PATH` if Playwright is installed separately.

```sh
slime build tools/slimefall/resources/typed.slime --lib --target web --release \
  --emit-shaders --emit-glsl-es --out target/typed-resource-readback
node tools/slimefall/resources/webgl2.cjs target/typed-resource-readback
```

This probe resolves the combined texture uniforms through the
[GLSL ES manifest](../../../docs/v0.0.8-webgl2.md) and checks the same two
pixels as Dawn and Metal. A second row detects any vertex Y flip.
